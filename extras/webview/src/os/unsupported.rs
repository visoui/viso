//! No platform web view.

use viso::services::Completer;
use viso::ui::native::{NativePlace, NativeSender};

use crate::{WebEvent, WebSettings, WebSource};

pub(crate) enum Browser {}

impl Browser {
    pub(crate) fn new(_events: NativeSender<WebEvent>, _settings: &WebSettings) -> Option<Self> {
        None
    }

    pub(crate) fn place(&mut self, _place: &NativePlace) {
        match *self {}
    }

    pub(crate) fn load(&mut self, _source: &WebSource) {
        match *self {}
    }

    pub(crate) fn reload(&mut self) {
        match *self {}
    }

    pub(crate) fn stop(&mut self) {
        match *self {}
    }

    pub(crate) fn go(&mut self, _delta: i32) {
        match *self {}
    }

    pub(crate) fn eval(&mut self, _script: &str, _done: Completer<String>) {
        match *self {}
    }
}
