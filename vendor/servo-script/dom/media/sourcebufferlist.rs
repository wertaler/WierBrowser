use crate::dom::bindings::inheritance::Castable;
use crate::dom::bindings::root::{Dom, DomRoot};
use crate::dom::eventtarget::EventTarget;
use dom_struct::dom_struct;
use js::context::JSContext;
use script_bindings::cell::DomRefCell;

use crate::dom::bindings::codegen::Bindings::SourceBufferListBinding::SourceBufferListMethods;
use crate::dom::mediasource::queue_event;
use crate::dom::sourcebuffer::SourceBuffer;
use crate::dom::window::Window;
use script_bindings::reflector::reflect_dom_object;

#[dom_struct]
pub(crate) struct SourceBufferList {
    target: EventTarget,
    buffers: DomRefCell<Vec<Dom<SourceBuffer>>>,
}

impl SourceBufferList {
    pub(crate) fn new(cx: &mut JSContext, window: &Window) -> DomRoot<Self> {
        reflect_dom_object(
            cx,
            Box::new(Self {
                target: EventTarget::new_inherited(),
                buffers: Default::default(),
            }),
            window,
        )
    }

    pub(crate) fn items(&self) -> Vec<DomRoot<SourceBuffer>> {
        self.buffers
            .borrow()
            .iter()
            .map(|b| DomRoot::from_ref(&**b))
            .collect()
    }

    pub(crate) fn add(&self, buffer: &SourceBuffer) {
        if !self.buffers.borrow().iter().any(|b| &**b == buffer) {
            self.buffers.borrow_mut().push(Dom::from_ref(buffer));
            queue_event(self.upcast(), "addsourcebuffer");
        }
    }

    pub(crate) fn remove(&self, buffer: &SourceBuffer) {
        let index = self.buffers.borrow().iter().position(|b| &**b == buffer);
        if let Some(i) = index {
            self.buffers.borrow_mut().remove(i);
            queue_event(self.upcast(), "removesourcebuffer");
        }
    }
}

impl SourceBufferListMethods<crate::DomTypeHolder> for SourceBufferList {
    fn Length(&self) -> u32 {
        self.buffers.borrow().len() as u32
    }
    fn IndexedGetter(&self, index: u32) -> Option<DomRoot<SourceBuffer>> {
        self.buffers
            .borrow()
            .get(index as usize)
            .map(|b| DomRoot::from_ref(&**b))
    }
    event_handler!(addsourcebuffer, GetOnaddsourcebuffer, SetOnaddsourcebuffer);
    event_handler!(
        removesourcebuffer,
        GetOnremovesourcebuffer,
        SetOnremovesourcebuffer
    );
}
