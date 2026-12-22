use crate::dom::bindings::codegen::Bindings::SourceBufferBinding::SourceBufferMethods;
use crate::dom::bindings::inheritance::Castable;
use crate::dom::bindings::root::{Dom, DomRoot};
use crate::dom::eventtarget::EventTarget;
use dom_struct::dom_struct;
use js::context::JSContext;

use crate::dom::bindings::codegen::Bindings::MediaSourceBinding::{
    EndOfStreamError, MediaSourceMethods, MediaSourceReadyState as State,
};
use crate::dom::bindings::error::{Error, ErrorResult, Fallible};
use crate::dom::bindings::refcounted::Trusted;
use crate::dom::bindings::reflector::DomGlobal;
use crate::dom::bindings::root::MutNullableDom;
use crate::dom::bindings::str::DOMString;
use crate::dom::html::htmlmediaelement::HTMLMediaElement;
use crate::dom::sourcebuffer::SourceBuffer;
use crate::dom::sourcebufferlist::SourceBufferList;
use crate::dom::window::Window;
use js::rust::HandleObject;
use script_bindings::reflector::reflect_dom_object_with_proto;
use std::cell::Cell;

pub(crate) fn queue_event(target: &EventTarget, name: &'static str) {
    let this = Trusted::new(target);
    target
        .global()
        .task_manager()
        .media_element_task_source()
        .queue(task!(mse_event: move |cx| {
            this.root().fire_event(cx, stylo_atoms::Atom::from(name));
        }));
}

#[dom_struct]
pub(crate) struct MediaSource {
    target: EventTarget,
    element: MutNullableDom<HTMLMediaElement>,
    buffers: Dom<SourceBufferList>,
    active: Dom<SourceBufferList>,
    state: Cell<State>,
    duration: Cell<f64>,
}

impl MediaSource {
    pub(crate) fn attach(&self, element: &HTMLMediaElement) -> bool {
        if self.state.get() != State::Closed {
            return false;
        }
        self.element.set(Some(element));
        self.state.set(State::Open);
        queue_event(self.upcast(), "sourceopen");
        true
    }

    pub(crate) fn detach(&self) {
        self.element.set(None);
        self.state.set(State::Closed);
        self.duration.set(f64::NAN);
        for b in self.buffers.items() {
            self.unlink(&b);
        }
        queue_event(self.upcast(), "sourceclose");
    }

    fn unlink(&self, b: &SourceBuffer) {
        b.detach();
        self.active.remove(b);
        self.buffers.remove(b);
    }

    pub(crate) fn open(&self) -> bool {
        self.state.get() == State::Open
    }
    pub(crate) fn ended(&self) -> bool {
        self.state.get() == State::Ended
    }
    pub(crate) fn reopen(&self) -> ErrorResult {
        if self.element.get().is_none_or(|e| e.in_error_state()) {
            return Err(Error::InvalidState(None));
        }
        if self.ended() {
            self.state.set(State::Open);
            queue_event(self.upcast(), "sourceopen");
        }
        Ok(())
    }

    fn idle(&self) -> ErrorResult {
        if !self.open() || self.buffers.items().iter().any(|b| b.Updating()) {
            return Err(Error::InvalidState(None));
        }
        Ok(())
    }

    pub(crate) fn streams(&self) -> Vec<DomRoot<SourceBuffer>> {
        self.buffers.items()
    }

    pub(crate) fn buffered(&self) -> Vec<(f64, f64)> {
        let mut active = self.active.items().into_iter();
        let Some(first) = active.next() else {
            return vec![];
        };
        let highest = self.highest_end();
        let extend = |mut ranges: Vec<(f64, f64)>| {
            if self.ended()
                && let Some(last) = ranges.last_mut()
            {
                last.1 = highest;
            }
            ranges
        };
        let mut ranges = extend(first.ranges());
        for b in active {
            let other = extend(b.ranges());
            let mut result = vec![];
            for &(start, end) in &ranges {
                for &(a, z) in &other {
                    let pair = (start.max(a), end.min(z));
                    if pair.0 < pair.1 {
                        result.push(pair);
                    }
                }
            }
            ranges = result;
        }
        ranges
    }

    fn highest_end(&self) -> f64 {
        self.streams()
            .iter()
            .filter_map(|b| b.ranges().last().map(|r| r.1))
            .fold(0., f64::max)
    }

    fn set_duration(&self, value: f64) {
        if self.duration.replace(value) != value
            && let Some(element) = self.element.get()
        {
            element.mse_duration(value);
        }
    }

    pub(crate) fn updated(&self, cx: &mut JSContext, buffer: &SourceBuffer) {
        if buffer.initialized() {
            self.active.add(buffer);
        }
        let end = self.highest_end();
        if self.duration.get().is_nan() && buffer.initialized() {
            self.set_duration(if end > 0. { end } else { f64::INFINITY });
        } else if end > self.duration.get() {
            self.set_duration(end);
        }
        if let Some(e) = self.element.get() {
            e.mse_updated(cx);
        }
    }

    pub(crate) fn finish(&self, error: Option<EndOfStreamError>) {
        if !self.open() {
            return;
        }
        self.state.set(State::Ended);
        queue_event(self.upcast(), "sourceended");
        if let Some(error) = error {
            if let Some(e) = self.element.get() {
                e.mse_error(error == EndOfStreamError::Network);
            }
        } else {
            self.set_duration(self.highest_end());
            if let Some(e) = self.element.get() {
                e.mse_schedule();
            }
        }
    }
}

impl MediaSourceMethods<crate::DomTypeHolder> for MediaSource {
    fn Constructor(
        cx: &mut JSContext,
        window: &Window,
        proto: Option<HandleObject>,
    ) -> Fallible<DomRoot<Self>> {
        let buffers = SourceBufferList::new(cx, window);
        let active = SourceBufferList::new(cx, window);
        Ok(reflect_dom_object_with_proto(
            cx,
            Box::new(Self {
                target: EventTarget::new_inherited(),
                element: Default::default(),
                buffers: Dom::from_ref(&*buffers),
                active: Dom::from_ref(&*active),
                state: Cell::new(State::Closed),
                duration: Cell::new(f64::NAN),
            }),
            window,
            proto,
        ))
    }
    fn IsTypeSupported(_: &Window, mime: DOMString) -> bool {
        let supported = wier_mse::supported(&mime.str());
        mse_log(format!("isTypeSupported({:?}) = {supported}", mime.str()));
        supported
    }
    fn SourceBuffers(&self) -> DomRoot<SourceBufferList> {
        DomRoot::from_ref(&self.buffers)
    }
    fn ActiveSourceBuffers(&self) -> DomRoot<SourceBufferList> {
        DomRoot::from_ref(&self.active)
    }
    fn ReadyState(&self) -> State {
        self.state.get()
    }
    fn Duration(&self) -> f64 {
        self.duration.get()
    }
    fn SetDuration(&self, value: f64) -> ErrorResult {
        if value.is_nan() || value < 0. {
            return Err(Error::Type(c"Invalid duration".to_owned()));
        }
        self.idle()?;
        if self.streams().iter().any(|b| b.latest_start() > value) {
            return Err(Error::InvalidState(None));
        }
        self.set_duration(value.max(self.highest_end()));
        Ok(())
    }

    fn AddSourceBuffer(
        &self,
        cx: &mut JSContext,
        mime: DOMString,
    ) -> Fallible<DomRoot<SourceBuffer>> {
        if mime.is_empty() {
            return Err(Error::Type(c"Empty media type".to_owned()));
        }
        if !wier_mse::supported(&mime.str()) {
            mse_log(format!("addSourceBuffer({:?}): тип не поддерживается", mime.str()));
            return Err(Error::NotSupported(None));
        }
        if !self.open() {
            return Err(Error::InvalidState(None));
        }
        let stream = wier_mse::Stream::new(&mime.str()).map_err(|e| {
            mse_log(format!("addSourceBuffer({:?}): не создан конвейер: {e:?}", mime.str()));
            Error::NotSupported(None)
        })?;
        mse_log(format!("addSourceBuffer({:?}): создан", mime.str()));
        if self.streams().iter().any(|b| b.video() == stream.video()) {
            return Err(Error::QuotaExceeded {
                quota: None,
                requested: None,
            });
        }
        let buffer = SourceBuffer::new(cx, self, stream);
        self.buffers.add(&buffer);
        Ok(buffer)
    }

    fn RemoveSourceBuffer(&self, buffer: &SourceBuffer) -> ErrorResult {
        if !self.streams().iter().any(|b| &**b == buffer) {
            return Err(Error::NotFound(None));
        }
        self.unlink(buffer);
        Ok(())
    }

    fn EndOfStream(&self, error: Option<EndOfStreamError>) -> ErrorResult {
        self.idle()?;
        self.finish(error);
        Ok(())
    }
    event_handler!(sourceopen, GetOnsourceopen, SetOnsourceopen);
    event_handler!(sourceended, GetOnsourceended, SetOnsourceended);
    event_handler!(sourceclose, GetOnsourceclose, SetOnsourceclose);
}

/// Диагностика MSE в журнал браузера (stderr): какие типы запрашивает сайт и что отвечает
/// реализация. Число строк за запуск ограничено, длина строки тоже.
fn mse_log(message: String) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static LOGGED: AtomicUsize = AtomicUsize::new(0);
    if LOGGED.fetch_add(1, Ordering::Relaxed) < 300 {
        let short: String = message.chars().take(300).collect();
        eprintln!("[mse] {short}");
    }
}
