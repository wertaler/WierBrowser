/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Implementation of cookie storage as specified in
//! <http://tools.ietf.org/html/rfc6265>

use std::cmp::Ordering;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::net::IpAddr;
use std::time::SystemTime;

use cookie::Cookie;
use hyper_serde::Serde;
use itertools::Itertools;
use log::{info, warn};
use malloc_size_of_derive::MallocSizeOf;
use net_traits::pub_domains::reg_suffix;
use net_traits::{
    CookieAsyncResponse, CookieChange, CookieChangeType, CookieData, CookieSource, SiteDescriptor,
};
use serde::{Deserialize, Serialize};
use servo_base::generic_channel::GenericCallback;
use servo_base::id::CookieStoreId;
use servo_url::ServoUrl;

use crate::cookie::ServoCookie;

/// Maximum length of cookie name plus value (RFC 6265bis, section 5.5).
const MAX_COOKIE_NAME_VALUE: usize = 4096;

#[derive(Clone, Debug, Deserialize, Serialize, MallocSizeOf)]
pub struct CookieStorage {
    version: u32,
    cookies_map: HashMap<String, Vec<ServoCookie>>,
    max_per_host: usize,
    #[serde(skip)]
    listeners: HashMap<CookieStoreId, (ServoUrl, GenericCallback<CookieAsyncResponse>)>,
    // WierBrowser patch: where the jar is persisted, and whether memory is ahead of the file.
    #[serde(skip)]
    #[ignore_malloc_size_of = "path"]
    persist_path: Option<std::path::PathBuf>,
    // `generation` grows on every real change; `saved_generation` is the last one known to be on disk.
    #[serde(skip)]
    generation: u64,
    #[serde(skip)]
    saved_generation: u64,
    // Serializes file writes and remembers the newest generation written, so an older snapshot
    // can never overwrite a newer one.
    #[serde(skip)]
    #[ignore_malloc_size_of = "sync"]
    writer: std::sync::Arc<std::sync::Mutex<u64>>,
}

struct ServoCookieChange {
    cookie: ServoCookie,
    type_: CookieChangeType,
}

#[derive(Debug)]
pub enum RemoveCookieError {
    Overlapping,
    NonHTTP,
}

impl CookieStorage {
    pub fn new(max_cookies: usize) -> CookieStorage {
        CookieStorage {
            version: 1,
            cookies_map: HashMap::new(),
            max_per_host: max_cookies,
            listeners: HashMap::new(),
            persist_path: None,
            generation: 0,
            saved_generation: 0,
            writer: Default::default(),
        }
    }

    /// WierBrowser patch: enable persistence to `path` (written by [`flush_jar`]).
    pub fn set_persist_path(&mut self, path: std::path::PathBuf) {
        self.persist_path = Some(path);
    }

    /// True if the content that matters (not last-access times) changed since the last
    /// successful write.
    pub fn is_dirty(&self) -> bool {
        self.persist_path.is_some() && self.generation != self.saved_generation
    }

    /// Order-independent hash of everything that is persisted and observable by sites.
    fn fingerprint(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        self.cookies_map
            .iter()
            .flat_map(|(site, cookies)| cookies.iter().map(move |c| (site, c)))
            .fold(0u64, |sum, (site, c)| {
                let mut h = DefaultHasher::new();
                site.hash(&mut h);
                c.cookie.name().hash(&mut h);
                c.cookie.value().hash(&mut h);
                c.cookie.domain().hash(&mut h);
                c.cookie.path().hash(&mut h);
                c.cookie.secure().hash(&mut h);
                c.cookie.http_only().hash(&mut h);
                format!("{:?}", c.cookie.same_site()).hash(&mut h);
                c.host_only.hash(&mut h);
                c.persistent.hash(&mut h);
                c.expiry_time.hash(&mut h);
                sum.wrapping_add(h.finish())
            })
    }

    /// Called by every mutating method with the fingerprint taken before the mutation:
    /// the generation advances only if the stored cookies really changed.
    fn note_change(&mut self, before: u64) {
        if self.fingerprint() != before {
            self.generation += 1;
        }
    }

    fn mark_saved(&mut self, generation: u64) {
        self.saved_generation = self.saved_generation.max(generation);
    }

    pub fn add_listener(
        &mut self,
        store_id: CookieStoreId,
        url: ServoUrl,
        callback: GenericCallback<CookieAsyncResponse>,
    ) {
        self.listeners.insert(store_id, (url, callback));
    }

    pub fn remove_listener(&mut self, store_id: CookieStoreId) {
        self.listeners.remove(&store_id);
    }

    pub fn send_response(&self, store_id: CookieStoreId, data: CookieData) {
        let Some((_, callback)) = self.listeners.get(&store_id) else {
            warn!("Async cookie request made for store id that is non-existent {store_id:?}");
            return;
        };
        if callback.send(CookieAsyncResponse { data }).is_err() {
            warn!("Unable to send cookie response to script thread");
        }
    }

    /// <https://cookiestore.spec.whatwg.org/#process-cookie-changes>
    fn process_cookie_changes(&self, changes: &[ServoCookieChange]) {
        // 1. For every Window window, run the following steps:
        for (url, callback) in self.listeners.values() {
            // 1.1. Let url be window’s relevant settings object’s creation URL.
            // 1.2. Let changes be the observable changes for url.
            let changes = observable_changes(url, changes);

            // 1.3. If changes is empty, then continue.
            if changes.is_empty() {
                continue;
            }

            // 1.4. Queue a global task on the DOM manipulation task source given window to fire a
            // change event named "change" with changes at window’s CookieStore.
            //
            // This is implemented in CookieListener::handle.
            if callback
                .send(CookieAsyncResponse {
                    data: CookieData::Change(changes),
                })
                .is_err()
            {
                warn!("Unable to send cookie change to script thread");
            }
        }

        // TODO: 2. For every service worker registration registration, fire a functional event
        // named "cookiechange" for the changes matching its cookie change subscription list.
    }

    // http://tools.ietf.org/html/rfc6265#section-5.3
    fn remove_inner(
        &mut self,
        cookie: &ServoCookie,
        url: &ServoUrl,
        source: CookieSource,
    ) -> Result<Option<ServoCookie>, RemoveCookieError> {
        let domain = reg_host(cookie.cookie.domain().as_ref().unwrap_or(&""));
        let cookies = self.cookies_map.entry(domain).or_default();

        // https://www.ietf.org/id/draft-ietf-httpbis-cookie-alone-01.txt Step 2
        if !cookie.cookie.secure().unwrap_or(false) && !url.is_secure_scheme() {
            let new_domain = cookie.cookie.domain().as_ref().unwrap().to_owned();
            let new_path = cookie.cookie.path().as_ref().unwrap().to_owned();

            let any_overlapping = cookies.iter().any(|c| {
                let existing_domain = c.cookie.domain().as_ref().unwrap().to_owned();
                let existing_path = c.cookie.path().as_ref().unwrap().to_owned();

                c.cookie.name() == cookie.cookie.name() &&
                    c.cookie.secure().unwrap_or(false) &&
                    (ServoCookie::domain_match(new_domain, existing_domain) ||
                        ServoCookie::domain_match(existing_domain, new_domain)) &&
                    ServoCookie::path_match(new_path, existing_path)
            });

            if any_overlapping {
                return Err(RemoveCookieError::Overlapping);
            }
        }

        // Step 11.1
        let position = cookies.iter().position(|c| {
            c.cookie.domain() == cookie.cookie.domain() &&
                c.cookie.path() == cookie.cookie.path() &&
                c.cookie.name() == cookie.cookie.name()
        });

        if let Some(ind) = position {
            // Step 11.4
            let c = cookies.remove(ind);

            // http://tools.ietf.org/html/rfc6265#section-5.3 step 11.2
            if c.cookie.http_only().unwrap_or(false) && source == CookieSource::NonHTTP {
                // Undo the removal.
                cookies.push(c);
                Err(RemoveCookieError::NonHTTP)
            } else {
                Ok(Some(c))
            }
        } else {
            Ok(None)
        }
    }

    fn delete_cookies_for_sites_inner(&mut self, sites: &Vec<String>) {
        // Note: We assume the number of sites is smaller than the number of
        // entries in the cookies map. If this assumption stops holding in
        // practice, this implementation can be revised to use `retain`
        // together with a temporary `HashSet` of sites.
        for site in sites {
            // TODO: We currently mark cookies as expired instead of removing
            // them immediately (same behavior as in the functions below).
            // This is safe because higher-level cookie accessors always call
            // `remove_expired_cookies_for_url` / `remove_all_expired_cookies`.
            // Consider whether we should instead delete the entries directly.
            if let Some(cookies) = self.cookies_map.get_mut(site) {
                for cookie in cookies.iter_mut() {
                    cookie.set_expiry_time_in_past();
                }
            }
        }
    }

    fn clear_session_cookies_inner(&mut self) {
        self.cookies_map
            .values_mut()
            .flat_map(|cookies| cookies.iter_mut())
            .filter(|cookie| !cookie.persistent)
            .for_each(|cookie| cookie.set_expiry_time_in_past());
    }

    fn clear_storage_inner(&mut self, url: Option<&ServoUrl>) {
        if let Some(url) = url {
            let domain = reg_host(url.host_str().unwrap_or(""));
            if let Some(cookies) = self.cookies_map.get_mut(&domain) {
                for cookie in cookies.iter_mut() {
                    cookie.set_expiry_time_in_past();
                }
            }
        } else {
            self.cookies_map.clear();
        }
    }

    fn delete_cookie_with_name_inner(&mut self, url: &ServoUrl, name: String) {
        let domain = reg_host(url.host_str().unwrap_or(""));
        if let Some(cookies) = self.cookies_map.get_mut(&domain) {
            for cookie in cookies.iter_mut() {
                if cookie.cookie.name() == name {
                    cookie.set_expiry_time_in_past();
                }
            }
        }
    }

    // http://tools.ietf.org/html/rfc6265#section-5.3
    fn push_inner(&mut self, mut cookie: ServoCookie, url: &ServoUrl, source: CookieSource) {
        // RFC 6265bis 5.5: a cookie whose name plus value exceeds 4096 bytes is ignored. Without this
        // youtube.com stored an `ST-*` cookie of ~384 KB, and every later request carried it.
        if cookie.cookie.name().len() + cookie.cookie.value().len() > MAX_COOKIE_NAME_VALUE {
            warn!(
                "ignoring oversized cookie {} ({} bytes) from {}",
                cookie.cookie.name(),
                cookie.cookie.value().len(),
                url.host_str().unwrap_or("")
            );
            return;
        }

        // https://www.ietf.org/id/draft-ietf-httpbis-cookie-alone-01.txt Step 1
        if cookie.cookie.secure().unwrap_or(false) && !url.is_secure_scheme() {
            return;
        }

        let Ok(old_cookie) = self.remove_inner(&cookie, url, source) else {
            // This new cookie is not allowed to overwrite an existing one.
            return;
        };

        // Step 11
        if let Some(old_cookie) = &old_cookie {
            // Step 11.3
            cookie.creation_time = old_cookie.creation_time;
        }

        // An already-expired cookie is never stored. Setting one is how cookies are deleted, and the
        // existing cookie (if any) has already been removed above.
        if is_cookie_expired(&cookie) {
            // https://cookiestore.spec.whatwg.org/#cookie-change
            // > A newly-created cookie which is immediately evicted is considered deleted.
            // NOTE: We do not process a change if the immediately evicted cookie does not overwrite
            // an existing cookie, as that cookie would not be observable by the browser. This
            // mirrors the behaviour of other browsers and WPT expectations.
            if old_cookie.is_some() {
                self.process_cookie_changes(&[ServoCookieChange {
                    cookie,
                    type_: CookieChangeType::Deleted,
                }]);
            }
            return;
        }

        // Step 12
        let mut changes = vec![];
        let domain = reg_host(cookie.cookie.domain().as_ref().unwrap_or(&""));
        let cookies = self.cookies_map.entry(domain).or_default();

        if cookies.len() == self.max_per_host {
            let old_len = cookies.len();
            changes.extend(evict_expired_cookies(cookies));

            // https://www.ietf.org/id/draft-ietf-httpbis-cookie-alone-01.txt
            if cookies.len() == old_len {
                let Some(evicted) =
                    evict_one_cookie(cookie.cookie.secure().unwrap_or(false), cookies)
                else {
                    return;
                };

                // https://cookiestore.spec.whatwg.org/#cookie-change
                // > A cookie which is otherwise evicted or removed is considered deleted
                changes.push(ServoCookieChange {
                    cookie: evicted,
                    type_: CookieChangeType::Deleted,
                });
            }
        }

        // https://cookiestore.spec.whatwg.org/#cookie-change
        // > A newly-created cookie which is not immediately evicted is considered changed.
        // NOTE: We do not process a change if the new cookie is identical to the existing one, as
        // that cookie would not be observable by the browser. This mirrors the behaviour of other
        // browsers and WPT expectations.
        let is_identical = old_cookie.is_some_and(|old_cookie| {
            old_cookie.cookie == cookie.cookie &&
                old_cookie.cookie.same_site() == cookie.cookie.same_site() &&
                old_cookie.expiry_time == cookie.expiry_time
        });
        if !is_identical {
            changes.push(ServoCookieChange {
                cookie: cookie.clone(),
                type_: CookieChangeType::Changed,
            });
        }

        cookies.push(cookie);

        // https://cookiestore.spec.whatwg.org/#ref-for-process-cookie-changes
        // > When any of the following conditions occur for a cookie store, perform the steps to
        // > process cookie changes.
        // > - A newly-created cookie is inserted into the cookie store.
        // > - A user agent evicts expired cookies from the cookie store.
        // > - A user agent removes excess cookies from the cookie store.
        self.process_cookie_changes(&changes);
    }

    pub fn cookie_comparator(a: &ServoCookie, b: &ServoCookie) -> Ordering {
        let a_path_len = a.cookie.path().as_ref().map_or(0, |p| p.len());
        let b_path_len = b.cookie.path().as_ref().map_or(0, |p| p.len());
        match a_path_len.cmp(&b_path_len) {
            Ordering::Equal => a.creation_time.cmp(&b.creation_time),
            // Ensure that longer paths are sorted earlier than shorter paths
            Ordering::Greater => Ordering::Less,
            Ordering::Less => Ordering::Greater,
        }
    }

    fn remove_expired_cookies_for_url_inner(&mut self, url: &ServoUrl) {
        let domain = reg_host(url.host_str().unwrap_or(""));
        if let Entry::Occupied(mut entry) = self.cookies_map.entry(domain) {
            let cookies = entry.get_mut();
            let expired = evict_expired_cookies(cookies);
            if cookies.is_empty() {
                entry.remove_entry();
            }

            // https://cookiestore.spec.whatwg.org/#ref-for-process-cookie-changes
            // > When any of the following conditions occur for a cookie store, perform the steps to
            // > process cookie changes.
            // > - A user agent evicts expired cookies from the cookie store.
            self.process_cookie_changes(&expired);
        }
    }

    fn remove_all_expired_cookies_inner(&mut self) {
        let expired: Vec<_> = self
            .cookies_map
            .values_mut()
            .flat_map(evict_expired_cookies)
            .collect();
        self.cookies_map.retain(|_, cookies| !cookies.is_empty());

        // https://cookiestore.spec.whatwg.org/#ref-for-process-cookie-changes
        // > When any of the following conditions occur for a cookie store, perform the steps to
        // > process cookie changes.
        // > - A user agent evicts expired cookies from the cookie store.
        self.process_cookie_changes(&expired);
    }

    // http://tools.ietf.org/html/rfc6265#section-5.4
    pub fn cookies_for_url(&mut self, url: &ServoUrl, source: CookieSource) -> Option<String> {
        // Let cookie-list be the set of cookies from the cookie store
        let cookie_list = self.cookies_data_for_url(url, source);

        let reducer = |acc: String, cookie: Cookie<'static>| -> String {
            // Serialize the cookie-list into a cookie-string by processing each cookie in the cookie-list in order:
            // If the cookies' name is not empty, output the cookie's name followed by the %x3D ("=") character.
            // If the cookies' value is not empty, output the cookie's value.
            // If there is an unprocessed cookie in the cookie-list, output the characters %x3B and %x20 ("; ").
            // Security: the above steps allow for "nameless" cookies which have proved to be a security footgun
            // especially with the new cookie name prefix proposals
            (match acc.len() {
                0 => acc,
                _ => acc + "; ",
            }) + cookie.name() +
                "=" +
                cookie.value()
        };

        // Serialize the cookie-list into a cookie-string by processing each cookie in the cookie-list in order
        // WierBrowser: на YouTube заголовок Cookie вырастал до ~179 КБ, и сервер закрывал HTTP/2-
        // соединение (`hpack_value_too_long`). Серверы принимают заголовок порядка 8-16 КБ, поэтому
        // длину ограничиваем, а причину раздувания пишем в журнал (только имена и размеры).
        const MAX_COOKIE_HEADER: usize = 8000;
        let cookies: Vec<Cookie<'static>> = cookie_list.collect();
        let total: usize = cookies
            .iter()
            .map(|c| c.name().len() + c.value().len() + 3)
            .sum();
        if total > MAX_COOKIE_HEADER {
            let mut sizes: Vec<(String, usize)> = cookies
                .iter()
                .map(|c| (c.name().to_owned(), c.value().len()))
                .collect();
            sizes.sort_by_key(|s| std::cmp::Reverse(s.1));
            let top: Vec<String> = sizes
                .iter()
                .take(5)
                .map(|(n, l)| format!("{n}={l}"))
                .collect();
            let mut names: Vec<&str> = cookies.iter().map(|c| c.name()).collect();
            names.sort_unstable();
            names.dedup();
            warn!(
                "cookie header for {} is {total} bytes ({} cookies, {} distinct names, largest: {}); trimming to {MAX_COOKIE_HEADER}",
                url.host_str().unwrap_or(""),
                cookies.len(),
                names.len(),
                top.join(", ")
            );
        }
        let mut seen_names = std::collections::HashSet::new();
        let mut used = 0usize;
        let mut result = String::new();
        for cookie in cookies {
            // одно значение на имя (список уже отсортирован: сначала самые специфичные пути)
            if !seen_names.insert(cookie.name().to_owned()) {
                continue;
            }
            let add = cookie.name().len() + cookie.value().len() + 3;
            if used + add > MAX_COOKIE_HEADER {
                continue;
            }
            used += add;
            result = reducer(result, cookie);
        }

        info!(" === COOKIES SENT: {}", result);
        match result.len() {
            0 => None,
            _ => Some(result),
        }
    }

    /// <https://cookiestore.spec.whatwg.org/#query-cookies>
    pub fn query_cookies(&mut self, url: &ServoUrl, name: Option<String>) -> Vec<Cookie<'static>> {
        // 1. Retrieve cookie-list given request-uri and "non-HTTP" source
        let cookie_list = self.cookies_data_for_url(url, CookieSource::NonHTTP);

        // 3. For each cookie in cookie-list, run these steps:
        // 3.2. If name is given, then run these steps:
        if let Some(name) = name {
            // Let cookieName be the result of running UTF-8 decode without BOM on cookie’s name.
            // If cookieName does not equal name, then continue.
            cookie_list.filter(|cookie| cookie.name() == name).collect()
        } else {
            cookie_list.collect()
        }

        // Note: we do not convert the list into CookieListItem's here, we do that in script to not not have to define
        // the binding types in net.

        // Return list
    }

    pub fn cookies_data_for_url<'a>(
        &'a mut self,
        url: &'a ServoUrl,
        source: CookieSource,
    ) -> impl Iterator<Item = cookie::Cookie<'static>> + 'a {
        let domain = reg_host(url.host_str().unwrap_or(""));
        let cookies = self.cookies_map.entry(domain).or_default();

        cookies
            .iter_mut()
            .filter(move |c| c.appropriate_for_url(url, source))
            .sorted_by(|a: &&mut ServoCookie, b: &&mut ServoCookie| {
                // The user agent SHOULD sort the cookie-list
                CookieStorage::cookie_comparator(a, b)
            })
            .map(|c| {
                // Update the last-access-time of each cookie in the cookie-list to the current date and time
                c.touch();
                c.cookie.clone()
            })
    }

    pub fn cookie_site_descriptors(&self) -> Vec<SiteDescriptor> {
        self.cookies_map
            .keys()
            .cloned()
            .map(SiteDescriptor::new)
            .collect()
    }
}

/// <https://cookiestore.spec.whatwg.org/#observable-changes>
fn observable_changes(url: &ServoUrl, changes: &[ServoCookieChange]) -> Vec<CookieChange> {
    // > The observable changes for url are the set of cookie changes to cookies in a cookie store
    // > which meet the requirements in step 1 of Cookies § Retrieval Algorithm’s steps to compute
    // > the "cookie-string from a given cookie store" with url as request-uri, for a "non-HTTP" API.
    changes
        .iter()
        .filter(|change| {
            change
                .cookie
                .appropriate_for_url(url, CookieSource::NonHTTP)
        })
        .map(|change| CookieChange {
            cookie: Serde(change.cookie.cookie.clone()),
            type_: change.type_.clone(),
        })
        .collect()
}

fn reg_host(url: &str) -> String {
    let host_for_ip_parse = url
        .strip_prefix('[')
        .and_then(|url| url.strip_suffix(']'))
        .unwrap_or(url);
    if let Ok(address) = host_for_ip_parse.parse::<IpAddr>() {
        debug_assert!(address.to_string() == address.to_string().to_lowercase());
        return address.to_string();
    }

    reg_suffix(url).to_lowercase()
}

fn is_cookie_expired(cookie: &ServoCookie) -> bool {
    matches!(cookie.expiry_time, Some(date_time) if date_time <= SystemTime::now())
}

fn evict_one_cookie(is_secure_cookie: bool, cookies: &mut Vec<ServoCookie>) -> Option<ServoCookie> {
    // Remove non-secure cookie with oldest access time
    if let Some((index, _)) = get_oldest_accessed(false, cookies) {
        return Some(cookies.remove(index));
    }

    // All secure cookies were found
    if !is_secure_cookie {
        return None;
    }
    let (index, _) = get_oldest_accessed(true, cookies)?;
    Some(cookies.remove(index))
}

fn evict_expired_cookies(cookies: &mut Vec<ServoCookie>) -> Vec<ServoCookieChange> {
    cookies
        .extract_if(.., |c| is_cookie_expired(c))
        // https://cookiestore.spec.whatwg.org/#cookie-change
        // > A cookie which is otherwise evicted or removed is considered deleted.
        .map(|cookie| ServoCookieChange {
            cookie,
            type_: CookieChangeType::Deleted,
        })
        .collect()
}

fn get_oldest_accessed(
    is_secure_cookie: bool,
    cookies: &mut [ServoCookie],
) -> Option<(usize, SystemTime)> {
    let mut oldest_accessed = None;
    for (i, c) in cookies.iter().enumerate() {
        if (c.cookie.secure().unwrap_or(false) == is_secure_cookie) &&
            oldest_accessed
                .as_ref()
                .is_none_or(|(_, current_oldest_time)| c.last_access < *current_oldest_time)
        {
            oldest_accessed = Some((i, c.last_access));
        }
    }
    oldest_accessed
}

// WierBrowser patch: every public mutating method is wrapped so that the change generation
// advances exactly when the stored cookies really changed (no change, no write).
impl CookieStorage {
    pub fn remove(
        &mut self,
        cookie: &ServoCookie,
        url: &ServoUrl,
        source: CookieSource,
    ) -> Result<Option<ServoCookie>, RemoveCookieError> {
        let before = self.fingerprint();
        let result = self.remove_inner(cookie, url, source);
        self.note_change(before);
        result
    }

    pub fn delete_cookies_for_sites(&mut self, sites: &Vec<String>) {
        let before = self.fingerprint();
        self.delete_cookies_for_sites_inner(sites);
        self.note_change(before);
    }

    pub fn clear_session_cookies(&mut self) {
        let before = self.fingerprint();
        self.clear_session_cookies_inner();
        self.note_change(before);
    }

    pub fn clear_storage(&mut self, url: Option<&ServoUrl>) {
        let before = self.fingerprint();
        self.clear_storage_inner(url);
        self.note_change(before);
    }

    pub fn delete_cookie_with_name(&mut self, url: &ServoUrl, name: String) {
        let before = self.fingerprint();
        self.delete_cookie_with_name_inner(url, name);
        self.note_change(before);
    }

    pub fn push(&mut self, cookie: ServoCookie, url: &ServoUrl, source: CookieSource) {
        let before = self.fingerprint();
        self.push_inner(cookie, url, source);
        self.note_change(before);
    }

    pub fn remove_expired_cookies_for_url(&mut self, url: &ServoUrl) {
        let before = self.fingerprint();
        self.remove_expired_cookies_for_url_inner(url);
        self.note_change(before);
    }

    pub fn remove_all_expired_cookies(&mut self) {
        let before = self.fingerprint();
        self.remove_all_expired_cookies_inner();
        self.note_change(before);
    }
}

/// WierBrowser patch: durably write the jar if it changed since the last successful write.
///
/// 1. Under a *read* lock: take a snapshot (serialized bytes + its generation). Nothing else
///    is done under the jar lock, so no file I/O ever blocks cookie users.
/// 2. Under the separate writer mutex: if no newer snapshot has been written already, write the
///    temporary file, fsync it, replace the target atomically and (Unix) fsync the directory.
/// 3. Only after success, record the generation as saved. A failed write leaves the jar dirty,
///    so the next call retries; a newer change made meanwhile has a higher generation and is
///    not marked saved by this call.
pub fn flush_jar(jar: &parking_lot::RwLock<CookieStorage>) -> std::io::Result<()> {
    let (generation, path, writer, bytes) = {
        let jar = jar.read();
        let Some(path) = jar.persist_path.clone() else {
            return Ok(());
        };
        if !jar.is_dirty() {
            return Ok(());
        }
        let bytes = serde_json::to_vec(&*jar).map_err(std::io::Error::other)?;
        (jar.generation, path, jar.writer.clone(), bytes)
    };
    {
        let mut newest_written = writer.lock().unwrap_or_else(|e| e.into_inner());
        if generation > *newest_written {
            write_file_atomically(&path, &bytes)?;
            *newest_written = generation;
        }
    }
    jar.write().mark_saved(generation);
    Ok(())
}

fn write_file_atomically(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("json.tmp");
    let result = (|| {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        // Unix: rename replaces the target atomically. Windows: std uses MoveFileExW with
        // MOVEFILE_REPLACE_EXISTING, which replaces the target but is not guaranteed to be atomic
        // against a crash during the call; the old file stays until the new one is in place, and
        // the complete new file already exists as `.json.tmp` (see `recover_pending`).
        std::fs::rename(&tmp, path)?;
        #[cfg(unix)]
        if let Some(dir) = path.parent() {
            std::fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Startup recovery: a crash between "temporary file complete" and "rename finished" can leave
/// a complete `.json.tmp` next to an older (or, on Windows, missing) main file. A temporary file
/// that parses as a whole jar is newer than the main file by construction and is adopted.
pub fn recover_pending(path: &std::path::Path) {
    let tmp = path.with_extension("json.tmp");
    let Ok(data) = std::fs::read(&tmp) else {
        return;
    };
    if serde_json::from_slice::<CookieStorage>(&data).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
}

#[cfg(test)]
mod persistence_tests {
    use servo_default_resources as _; // registers the resource reader (public suffix list)

    use std::path::PathBuf;
    use std::sync::Arc;

    use parking_lot::RwLock;

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wier-jar-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn url() -> ServoUrl {
        ServoUrl::parse("http://example.test/").unwrap()
    }

    fn set(jar: &RwLock<CookieStorage>, header: &str) {
        let cookie = ServoCookie::from_cookie_string(header, &url(), CookieSource::HTTP).unwrap();
        jar.write().push(cookie, &url(), CookieSource::HTTP);
    }

    fn jar_at(dir: &std::path::Path) -> RwLock<CookieStorage> {
        let mut jar = CookieStorage::new(150);
        jar.set_persist_path(dir.join("cookie_jar.json"));
        RwLock::new(jar)
    }

    fn on_disk(dir: &std::path::Path) -> CookieStorage {
        serde_json::from_slice(&std::fs::read(dir.join("cookie_jar.json")).unwrap()).unwrap()
    }

    fn names(jar: &CookieStorage) -> Vec<String> {
        let mut v: Vec<String> = jar
            .cookies_map
            .values()
            .flatten()
            .map(|c| c.cookie.name().to_string())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn oversized_cookie_is_ignored() {
        let mut jar = CookieStorage::new(150);
        let big = format!("ST-big={}; Path=/", "x".repeat(5000));
        let cookie = ServoCookie::from_cookie_string(&big, &url(), CookieSource::HTTP).unwrap();
        jar.push(cookie, &url(), CookieSource::HTTP);
        let small = ServoCookie::from_cookie_string("ok=1; Path=/", &url(), CookieSource::HTTP).unwrap();
        jar.push(small, &url(), CookieSource::HTTP);
        assert_eq!(jar.cookies_for_url(&url(), CookieSource::HTTP).as_deref(), Some("ok=1"));
    }

    #[test]
    fn cookie_header_is_capped_so_servers_do_not_reject_it() {
        let mut jar = CookieStorage::new(150);
        for i in 0..100 {
            let header = format!("c{i}={}; Path=/", "x".repeat(300));
            let cookie = ServoCookie::from_cookie_string(&header, &url(), CookieSource::HTTP).unwrap();
            jar.push(cookie, &url(), CookieSource::HTTP);
        }
        let header = jar.cookies_for_url(&url(), CookieSource::HTTP).unwrap();
        assert!(header.len() <= 8000, "длина заголовка {}", header.len());
        assert!(header.contains("c0="));
    }

    #[test]
    fn add_update_delete_are_saved() {
        let dir = temp("crud");
        let jar = jar_at(&dir);
        set(&jar, "a=1; Max-Age=3600");
        set(&jar, "b=1; Max-Age=3600");
        flush_jar(&jar).unwrap();
        assert_eq!(names(&on_disk(&dir)), ["a", "b"]);

        set(&jar, "a=2; Max-Age=3600");
        flush_jar(&jar).unwrap();
        let disk = on_disk(&dir);
        let a = disk.cookies_map.values().flatten().find(|c| c.cookie.name() == "a").unwrap();
        assert_eq!(a.cookie.value(), "2");

        // Site deletes cookie `a` (Max-Age=0), as a logout does.
        set(&jar, "a=; Max-Age=0");
        flush_jar(&jar).unwrap();
        assert_eq!(names(&on_disk(&dir)), ["b"]);
    }

    #[test]
    fn several_set_cookie_in_one_response() {
        let dir = temp("several");
        let jar = jar_at(&dir);
        for h in ["x=1; Max-Age=60", "y=2", "z=3; Max-Age=60; HttpOnly"] {
            set(&jar, h);
        }
        flush_jar(&jar).unwrap();
        assert_eq!(names(&on_disk(&dir)), ["x", "y", "z"]);
    }

    #[test]
    fn expiry_is_saved_and_values_are_not_altered() {
        let dir = temp("expiry");
        let jar = jar_at(&dir);
        set(&jar, "keep=1; Max-Age=3600");
        set(&jar, "gone=1; Max-Age=1");
        flush_jar(&jar).unwrap();
        let before = on_disk(&dir);
        let keep = before.cookies_map.values().flatten().find(|c| c.cookie.name() == "keep").unwrap();
        let expiry = keep.expiry_time.unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1300));
        jar.write().remove_all_expired_cookies();
        assert!(jar.read().is_dirty(), "expiry is a real change");
        flush_jar(&jar).unwrap();
        let after = on_disk(&dir);
        assert_eq!(names(&after), ["keep"]);
        let keep = after.cookies_map.values().flatten().next().unwrap();
        assert_eq!(keep.expiry_time.unwrap(), expiry, "Max-Age must not be rewritten");
    }

    #[test]
    fn session_and_persistent_are_distinguished() {
        let dir = temp("session");
        let jar = jar_at(&dir);
        set(&jar, "p=1; Max-Age=3600");
        set(&jar, "s=1");
        jar.write().clear_session_cookies();
        // Upstream marks them expired; the sweep (run before every cookie read) removes them.
        jar.write().remove_all_expired_cookies();
        flush_jar(&jar).unwrap();
        assert_eq!(names(&on_disk(&dir)), ["p"], "session cookie dropped, persistent kept");
    }

    #[test]
    fn no_real_change_means_no_write() {
        let dir = temp("nochange");
        let jar = jar_at(&dir);
        set(&jar, "a=1");
        flush_jar(&jar).unwrap();
        assert!(!jar.read().is_dirty());
        // Same session cookie again (a repeated Max-Age would move the expiry, which is a real change), deletion of a missing cookie, clearing session cookies when
        // there are none, expiry sweep with nothing expired.
        set(&jar, "a=1");
        set(&jar, "missing=; Max-Age=0");
        jar.write().delete_cookie_with_name(&url(), "nothing".into());
        jar.write().remove_all_expired_cookies();
        jar.write().remove_expired_cookies_for_url(&url());
        assert!(!jar.read().is_dirty(), "nothing really changed");
        let modified = std::fs::metadata(dir.join("cookie_jar.json")).unwrap().modified().unwrap();
        flush_jar(&jar).unwrap();
        assert_eq!(modified, std::fs::metadata(dir.join("cookie_jar.json")).unwrap().modified().unwrap());
    }

    #[test]
    fn failed_write_keeps_dirty_and_is_retried() {
        let dir = temp("fail");
        let missing = dir.join("not-yet");
        let mut storage = CookieStorage::new(150);
        storage.set_persist_path(missing.join("cookie_jar.json"));
        let jar = RwLock::new(storage);
        set(&jar, "a=1; Max-Age=3600");
        assert!(flush_jar(&jar).is_err(), "directory is unavailable");
        assert!(jar.read().is_dirty(), "failure must not mark data as saved");
        assert!(!missing.join("cookie_jar.json.tmp").exists());
        std::fs::create_dir_all(&missing).unwrap();
        flush_jar(&jar).unwrap();
        assert!(!jar.read().is_dirty());
        assert_eq!(names(&on_disk(&missing)), ["a"]);
    }

    #[test]
    fn stale_snapshot_never_overwrites_newer() {
        let dir = temp("stale");
        let jar = jar_at(&dir);
        set(&jar, "new=1; Max-Age=3600");
        // Pretend a writer already stored a much newer generation.
        *jar.read().writer.lock().unwrap() = u64::MAX - 1;
        std::fs::write(dir.join("cookie_jar.json"), b"newer-content").unwrap();
        flush_jar(&jar).unwrap();
        assert_eq!(std::fs::read(dir.join("cookie_jar.json")).unwrap(), b"newer-content");
    }

    #[test]
    fn concurrent_changes_are_not_lost() {
        let dir = temp("concurrent");
        let jar = Arc::new(jar_at(&dir));
        let mut threads = vec![];
        for t in 0..8 {
            let jar = jar.clone();
            threads.push(std::thread::spawn(move || {
                for i in 0..15 {
                    set(&jar, &format!("c{t}_{i}=1; Max-Age=3600"));
                    flush_jar(&jar).unwrap();
                }
            }));
        }
        for t in threads {
            t.join().unwrap();
        }
        flush_jar(&jar).unwrap();
        assert_eq!(names(&on_disk(&dir)).len(), 120);
        assert!(!jar.read().is_dirty());
    }

    #[test]
    fn crash_during_write_leaves_a_usable_profile() {
        let dir = temp("crash");
        let path = dir.join("cookie_jar.json");
        let jar = jar_at(&dir);
        set(&jar, "old=1; Max-Age=3600");
        flush_jar(&jar).unwrap();

        // Crash while the temporary file was half written: the old file stays, junk is removed.
        std::fs::write(path.with_extension("json.tmp"), b"{\"cookies_map\":{\"x").unwrap();
        recover_pending(&path);
        assert_eq!(names(&on_disk(&dir)), ["old"]);
        assert!(!path.with_extension("json.tmp").exists());

        // Crash after the new file was complete but before the rename: it is adopted.
        set(&jar, "newer=1; Max-Age=3600");
        let bytes = serde_json::to_vec(&*jar.read()).unwrap();
        std::fs::write(path.with_extension("json.tmp"), bytes).unwrap();
        recover_pending(&path);
        assert_eq!(names(&on_disk(&dir)), ["newer", "old"]);
    }
}
