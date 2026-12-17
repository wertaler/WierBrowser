//! История одной вкладки.
//!
//! Servo не умеет принимать сохранённую историю обратно, поэтому она состоит из трёх частей:
//! `past` и `future` храним мы (например, после перезапуска), `live` ведёт сам Servo.

use url::Url;

#[derive(Default)]
pub struct History {
    past: Vec<Url>,
    live: Vec<Url>,
    current: usize,
    future: Vec<Url>,
}

impl History {
    pub fn restore(mut entries: Vec<Url>, index: usize) -> Self {
        if entries.is_empty() {
            return Self::default();
        }
        let index = index.min(entries.len() - 1);
        let future = entries.split_off(index + 1);
        let live = entries.split_off(index);
        Self {
            past: entries,
            live,
            current: 0,
            future,
        }
    }

    pub fn current(&self) -> Option<&Url> {
        self.live.get(self.current)
    }

    /// Обновление от Servo (`notify_history_changed`).
    pub fn update(&mut self, entries: Vec<Url>, current: usize) {
        // Появилась новая запись, то есть пользователь ушёл по другой ссылке:
        // старое «Вперёд» больше не действует.
        if entries.len() >= 2 && entries != self.live {
            self.future.clear();
        }
        self.live = entries;
        self.current = current;
    }

    /// WebView больше нет (страница упала): вся история переходит под наше управление.
    pub fn detach(&mut self) {
        let (entries, index) = self.snapshot(usize::MAX);
        *self = Self::restore(entries, index);
    }

    /// Переход на новый адрес в новой WebView.
    pub fn navigate(&mut self, url: Url) {
        self.detach();
        self.past.append(&mut self.live);
        self.future.clear();
        self.live = vec![url];
        self.current = 0;
    }

    pub fn has_past(&self) -> bool {
        !self.past.is_empty()
    }

    pub fn has_future(&self) -> bool {
        !self.future.is_empty()
    }

    /// Шаг назад за пределы истории Servo. Возвращает адрес для новой WebView.
    pub fn step_back(&mut self) -> Option<Url> {
        let target = self.past.pop()?;
        let mut future = std::mem::take(&mut self.live);
        future.append(&mut self.future);
        self.future = future;
        self.live = vec![target.clone()];
        self.current = 0;
        Some(target)
    }

    /// Шаг вперёд за пределы истории Servo. Возвращает адрес для новой WebView.
    pub fn step_forward(&mut self) -> Option<Url> {
        if self.future.is_empty() {
            return None;
        }
        let target = self.future.remove(0);
        self.past.append(&mut self.live);
        self.live = vec![target.clone()];
        self.current = 0;
        Some(target)
    }

    /// Полная история для сохранения: не больше `max` записей вокруг текущей.
    pub fn snapshot(&self, max: usize) -> (Vec<Url>, usize) {
        let all: Vec<&Url> = self
            .past
            .iter()
            .chain(&self.live)
            .chain(&self.future)
            .collect();
        if all.is_empty() {
            return (Vec::new(), 0);
        }
        let index = (self.past.len() + self.current).min(all.len() - 1);
        let start = index
            .saturating_sub(max / 2)
            .min(all.len().saturating_sub(max));
        let end = (start + max).min(all.len());
        (
            all[start..end].iter().map(|u| (*u).clone()).collect(),
            index - start,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(n: u32) -> Url {
        Url::parse(&format!("https://site.test/{n}")).unwrap()
    }

    #[test]
    fn restore_then_walk() {
        let mut h = History::restore(vec![u(1), u(2), u(3)], 1);
        assert_eq!(h.current(), Some(&u(2)));
        assert_eq!(h.step_back(), Some(u(1)));
        assert_eq!(h.snapshot(50), (vec![u(1), u(2), u(3)], 0));
        assert_eq!(h.step_forward(), Some(u(2)));
        assert_eq!(h.step_forward(), Some(u(3)));
        assert_eq!(h.snapshot(50), (vec![u(1), u(2), u(3)], 2));
        assert!(!h.has_future());
    }

    #[test]
    fn new_navigation_drops_future() {
        let mut h = History::restore(vec![u(1), u(2), u(3)], 1);
        h.update(vec![u(2)], 0);
        assert!(h.has_future());
        h.update(vec![u(2), u(9)], 1);
        assert!(!h.has_future());
        assert_eq!(h.snapshot(50), (vec![u(1), u(2), u(9)], 2));
    }

    #[test]
    fn crash_then_walk() {
        let mut h = History::restore(vec![u(1), u(2)], 1);
        h.update(vec![u(2), u(3)], 1);
        h.detach();
        assert_eq!(h.step_back(), Some(u(2)));
        h.navigate(u(9));
        assert_eq!(h.snapshot(50), (vec![u(1), u(2), u(9)], 2));
    }

    #[test]
    fn native_traversal_keeps_future() {
        let mut h = History::restore(vec![u(1), u(2)], 1);
        h.update(vec![u(2), u(3)], 1);
        h.update(vec![u(2), u(3)], 0);
        assert_eq!(h.snapshot(50), (vec![u(1), u(2), u(3)], 1));
    }

    #[test]
    fn snapshot_is_bounded() {
        let h = History::restore((0..200).map(u).collect(), 150);
        let (entries, index) = h.snapshot(50);
        assert_eq!(entries.len(), 50);
        assert_eq!(entries[index], u(150));
    }
}
