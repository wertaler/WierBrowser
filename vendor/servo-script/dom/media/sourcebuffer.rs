use crate::dom::bindings::codegen::Bindings::MediaSourceBinding::{
    EndOfStreamError, MediaSourceMethods,
};
use crate::dom::bindings::inheritance::Castable;
use crate::dom::bindings::root::{Dom, DomRoot};
use crate::dom::eventtarget::EventTarget;
use dom_struct::dom_struct;
use js::context::JSContext;
use std::cell::RefCell;

use crate::dom::bindings::buffer_source::get_buffer_source_slice;
use crate::dom::bindings::codegen::Bindings::SourceBufferBinding::{
    AppendMode, SourceBufferMethods,
};
use crate::dom::bindings::codegen::UnionTypes::ArrayBufferViewOrArrayBuffer;
use crate::dom::bindings::error::{Error, ErrorResult, Fallible};
use crate::dom::bindings::num::Finite;
use crate::dom::bindings::refcounted::Trusted;
use crate::dom::bindings::reflector::DomGlobal;
use crate::dom::bindings::str::DOMString;
use crate::dom::mediasource::{MediaSource, queue_event};
use crate::dom::timeranges::{TimeRanges, TimeRangesContainer};
use script_bindings::reflector::reflect_dom_object;
use std::cell::Cell;

#[dom_struct]
pub(crate) struct SourceBuffer {
    target: EventTarget,
    source: Dom<MediaSource>,
    updating: Cell<bool>,
    removed: Cell<bool>,
    generation: Cell<u64>,
    removing: Cell<bool>,
    #[no_trace]
    #[ignore_malloc_size_of = "GStreamer objects and compressed samples"]
    stream: RefCell<wier_mse::Stream>,
    mode: Cell<AppendMode>,
    offset: Cell<f64>,
    start: Cell<f64>,
    end: Cell<f64>,
}

impl SourceBuffer {
    /// Доступ к потоку из HTMLMediaElement (поле приватно: требование `dom_struct`).
    pub(crate) fn stream(&self) -> &RefCell<wier_mse::Stream> {
        &self.stream
    }

    pub(crate) fn new(
        cx: &mut JSContext,
        source: &MediaSource,
        stream: wier_mse::Stream,
    ) -> DomRoot<Self> {
        reflect_dom_object(
            cx,
            Box::new(Self {
                target: EventTarget::new_inherited(),
                source: Dom::from_ref(source),
                updating: Cell::new(false),
                removed: Cell::new(false),
                removing: Cell::new(false),
                generation: Cell::new(0),
                stream: RefCell::new(stream),
                mode: Cell::new(AppendMode::Segments),
                offset: Cell::new(0.),
                start: Cell::new(0.),
                end: Cell::new(f64::INFINITY),
            }),
            &*source.global(),
        )
    }

    pub(crate) fn video(&self) -> bool {
        self.stream.borrow().video()
    }
    pub(crate) fn initialized(&self) -> bool {
        self.stream.borrow().initialized()
    }
    pub(crate) fn ranges(&self) -> Vec<(f64, f64)> {
        self.stream.borrow().ranges()
    }
    pub(crate) fn latest_start(&self) -> f64 {
        self.stream.borrow().latest_start()
    }

    fn idle(&self) -> ErrorResult {
        if self.updating.get() || self.removed.get() {
            return Err(Error::InvalidState(None));
        }
        Ok(())
    }
    fn cancel(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        if self.updating.replace(false) {
            queue_event(self.upcast(), "abort");
            queue_event(self.upcast(), "updateend");
        }
        self.removing.set(false);
    }
    pub(crate) fn detach(&self) {
        self.cancel();
        self.removed.set(true);
        self.stream.borrow_mut().clear();
    }

    fn update(&self, op: wier_mse::Operation) {
        self.updating.set(true);
        self.removing
            .set(matches!(op, wier_mse::Operation::Remove(..)));
        queue_event(self.upcast(), "updatestart");
        let this = Trusted::new(self);
        let generation = self.generation.get();
        self.global()
            .task_manager()
            .media_element_task_source()
            .queue(task!(mse_update: move |cx| {
                let b=this.root();
                if b.generation.get()!=generation {return;}
                let result=b.stream.borrow_mut().update(op);
                b.updating.set(false);
                b.removing.set(false);
                if let Ok(offset)=result {
                    if let Some(value)=offset { b.offset.set(value); }
                    queue_event(b.upcast(),"update");
                    queue_event(b.upcast(),"updateend");
                    b.source.updated(cx,&b);
                } else {
                    if let Err(e)=&result { eprintln!("[mse] ошибка обработки фрагмента: {}", e.chars().take(300).collect::<String>()); }
                    queue_event(b.upcast(),"error");
                    queue_event(b.upcast(),"updateend");
                    b.source.finish(Some(EndOfStreamError::Decode));
                }
            }));
    }
}

impl SourceBufferMethods<crate::DomTypeHolder> for SourceBuffer {
    fn Updating(&self) -> bool {
        self.updating.get()
    }
    fn Mode(&self) -> AppendMode {
        self.mode.get()
    }
    fn TimestampOffset(&self) -> Finite<f64> {
        Finite::wrap(self.offset.get())
    }
    fn AppendWindowStart(&self) -> Finite<f64> {
        Finite::wrap(self.start.get())
    }
    fn AppendWindowEnd(&self) -> f64 {
        self.end.get()
    }
    fn GetBuffered(&self, cx: &mut JSContext) -> Fallible<DomRoot<TimeRanges>> {
        if self.removed.get() {
            return Err(Error::InvalidState(None));
        }
        let mut ranges = TimeRangesContainer::default();
        for (start, end) in self.ranges() {
            let _ = ranges.add(start, end);
        }
        Ok(TimeRanges::new(cx, self.global().as_window(), ranges))
    }

    fn SetMode(&self, mode: AppendMode) -> ErrorResult {
        self.idle()?;
        self.source.reopen()?;
        if mode == AppendMode::Sequence {
            self.offset.set(self.ranges().last().map_or(0., |r| r.1));
        }
        self.mode.set(mode);
        Ok(())
    }
    fn SetTimestampOffset(&self, value: Finite<f64>) -> ErrorResult {
        self.idle()?;
        self.source.reopen()?;
        self.offset.set(*value);
        Ok(())
    }
    fn SetAppendWindowStart(&self, value: Finite<f64>) -> ErrorResult {
        self.idle()?;
        if *value < 0. || *value >= self.end.get() {
            return Err(Error::Type(c"Invalid window start".to_owned()));
        }
        self.start.set(*value);
        Ok(())
    }
    fn SetAppendWindowEnd(&self, value: f64) -> ErrorResult {
        self.idle()?;
        if value.is_nan() || value <= self.start.get() {
            return Err(Error::Type(c"Invalid window end".to_owned()));
        }
        self.end.set(value);
        Ok(())
    }
    fn AppendBuffer(&self, cx: &mut JSContext, data: ArrayBufferViewOrArrayBuffer) -> ErrorResult {
        self.idle()?;
        self.source.reopen()?;
        let bytes = get_buffer_source_slice(&data, cx.no_gc());
        if !self.stream.borrow().fits(bytes.len()) {
            return Err(Error::QuotaExceeded {
                quota: None,
                requested: None,
            });
        }
        self.update(wier_mse::Operation::Append {
            bytes: bytes.to_vec(),
            offset: self.offset.get(),
            sequence: self.mode.get() == AppendMode::Sequence,
            window: (self.start.get(), self.end.get()),
        });
        Ok(())
    }
    fn Remove(&self, start: Finite<f64>, end: f64) -> ErrorResult {
        self.idle()?;
        let duration = self.source.Duration();
        if duration.is_nan() || *start < 0. || *start > duration || end.is_nan() || end <= *start {
            return Err(Error::Type(c"Invalid removal range".to_owned()));
        }
        self.source.reopen()?;
        self.update(wier_mse::Operation::Remove(*start, end));
        Ok(())
    }
    fn Abort(&self) -> ErrorResult {
        if self.removed.get() || !self.source.open() || self.removing.get() {
            return Err(Error::InvalidState(None));
        }
        self.cancel();
        self.stream.borrow_mut().reset_parser();
        self.start.set(0.);
        self.end.set(f64::INFINITY);
        Ok(())
    }
    fn ChangeType(&self, mime: DOMString) -> ErrorResult {
        if mime.is_empty() {
            return Err(Error::Type(c"Empty media type".to_owned()));
        }
        self.idle()?;
        if !self.stream.borrow().accepts(&mime.str()) {
            return Err(Error::NotSupported(None));
        }
        self.source.reopen()?;
        self.stream.borrow_mut().reset_parser();
        Ok(())
    }
    event_handler!(updatestart, GetOnupdatestart, SetOnupdatestart);
    event_handler!(update, GetOnupdate, SetOnupdate);
    event_handler!(updateend, GetOnupdateend, SetOnupdateend);
    event_handler!(error, GetOnerror, SetOnerror);
    event_handler!(abort, GetOnabort, SetOnabort);
}
