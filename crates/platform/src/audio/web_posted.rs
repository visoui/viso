//! Audio output on a web build without shared memory: the page renders the
//! blocks itself, a few milliseconds' worth at a time on a timer, and posts
//! them to an AudioWorklet that plays what it was sent, in order, and says
//! how much it played, so the page keeps a little ahead of it. The worklet
//! runs no module code, so it needs no memory of the page's: its processor
//! is a small script of its own.
//!
//! What is queued is the latency: about [`AHEAD`] frames, enough to ride out
//! a timer that fires late. A tab the browser throttles plays silence where
//! the page fell behind.

use std::cell::RefCell;
use std::rc::Rc;

use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::{JsValue, wasm_bindgen};

use super::{AudioError, AudioFormat, AudioRender};

const CHANNELS: usize = 2;
/// The frames rendered at once.
const BLOCK: usize = 512;
/// The frames the page keeps queued ahead of what plays.
const AHEAD: f64 = 4096.0;
/// How often the page tops the queue up, in milliseconds.
const EVERY: i32 = 10;

#[wasm_bindgen(inline_js = r#"
const PROCESSOR = `registerProcessor("viso-audio-posted", class extends AudioWorkletProcessor {
    constructor() {
        super();
        this.queue = [];
        this.at = 0;
        this.port.onmessage = (e) => {
            if (e.data === "clear") {
                this.queue = [];
                this.at = 0;
            } else {
                this.queue.push(e.data);
            }
        };
    }
    process(inputs, outputs) {
        const out = outputs[0];
        const left = out[0];
        const right = out[1] || out[0];
        const n = left.length;
        let done = 0;
        while (done < n && this.queue.length > 0) {
            const block = this.queue[0];
            const frames = block.length >> 1;
            const take = Math.min(n - done, frames - this.at);
            for (let i = 0; i < take; i++) {
                left[done + i] = block[2 * (this.at + i)];
                right[done + i] = block[2 * (this.at + i) + 1];
            }
            done += take;
            this.at += take;
            if (this.at >= frames) {
                this.queue.shift();
                this.at = 0;
            }
        }
        for (let i = done; i < n; i++) {
            left[i] = 0;
            right[i] = 0;
        }
        if (done > 0) {
            this.port.postMessage(done);
        }
        return true;
    }
});`;

export function visoPostedOpen() {
    const context = new AudioContext();
    const state = { context, node: null, queued: 0, waiting: [] };
    const url = URL.createObjectURL(new Blob([PROCESSOR], { type: "application/javascript" }));
    context.audioWorklet.addModule(url).then(() => {
        URL.revokeObjectURL(url);
        const node = new AudioWorkletNode(context, "viso-audio-posted", {
            numberOfInputs: 0,
            numberOfOutputs: 1,
            outputChannelCount: [2],
        });
        node.port.onmessage = (e) => {
            state.queued = Math.max(0, state.queued - e.data);
        };
        node.connect(context.destination);
        state.node = node;
        for (const block of state.waiting) {
            node.port.postMessage(block, [block.buffer]);
        }
        state.waiting = [];
    });
    return state;
}

export function visoPostedRate(state) {
    return state.context.sampleRate;
}

export function visoPostedQueued(state) {
    return state.queued;
}

export function visoPostedPush(state, block) {
    state.queued += block.length >> 1;
    if (state.node) {
        state.node.port.postMessage(block, [block.buffer]);
    } else {
        state.waiting.push(block);
    }
}

export function visoPostedStart(state) {
    state.context.resume();
}

export function visoPostedStop(state) {
    state.context.suspend();
    if (state.node) {
        state.node.port.postMessage("clear");
    }
    state.waiting = [];
    state.queued = 0;
}

export function visoPostedEnd(state) {
    if (state.node) {
        state.node.disconnect();
    }
    state.context.close();
}

export function visoPostedEvery(ms, f) {
    return setInterval(f, ms);
}

export function visoPostedCancel(id) {
    clearInterval(id);
}
"#)]
extern "C" {
    #[wasm_bindgen(catch, js_name = visoPostedOpen)]
    fn posted_open() -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = visoPostedRate)]
    fn posted_rate(state: &JsValue) -> f64;
    #[wasm_bindgen(js_name = visoPostedQueued)]
    fn posted_queued(state: &JsValue) -> f64;
    #[wasm_bindgen(js_name = visoPostedPush)]
    fn posted_push(state: &JsValue, block: js_sys::Float32Array);
    #[wasm_bindgen(js_name = visoPostedStart)]
    fn posted_start(state: &JsValue);
    #[wasm_bindgen(js_name = visoPostedStop)]
    fn posted_stop(state: &JsValue);
    #[wasm_bindgen(js_name = visoPostedEnd)]
    fn posted_end(state: &JsValue);
    #[wasm_bindgen(js_name = visoPostedEvery)]
    fn posted_every(ms: i32, f: &js_sys::Function) -> i32;
    #[wasm_bindgen(js_name = visoPostedCancel)]
    fn posted_cancel(id: i32);
}

/// What the timer renders through, and its scratch.
struct Pump {
    render: AudioRender,
    /// A block, channel-major as the render writes it.
    planar: Vec<f32>,
    /// The same block, interleaved as the worklet plays it.
    interleaved: Vec<f32>,
}

impl Pump {
    /// Renders blocks until `AHEAD` frames are queued in `state`.
    fn top_up(&mut self, state: &JsValue) {
        while posted_queued(state) < AHEAD {
            self.planar.fill(0.0);
            (self.render)(&mut self.planar);
            let (left, right) = self.planar.split_at(BLOCK);
            for (i, (l, r)) in left.iter().zip(right).enumerate() {
                self.interleaved[2 * i] = *l;
                self.interleaved[2 * i + 1] = *r;
            }
            posted_push(state, js_sys::Float32Array::from(&self.interleaved[..]));
        }
    }
}

pub(super) struct Output {
    state: JsValue,
    /// The timer while started: its id and its closure, kept alive with it.
    timer: Option<(i32, Closure<dyn FnMut()>)>,
}

impl Output {
    pub(super) fn open() -> Result<(Output, AudioFormat), AudioError> {
        let state = posted_open().map_err(|e| AudioError::Device(format!("{e:?}")))?;
        let format = AudioFormat {
            sample_rate: posted_rate(&state),
            channels: CHANNELS,
            max_frames: BLOCK,
        };
        Ok((Output { state, timer: None }, format))
    }

    pub(super) fn start(
        &mut self,
        render: AudioRender,
        _format: AudioFormat,
    ) -> Result<(), AudioError> {
        self.stop();
        let pump = Rc::new(RefCell::new(Pump {
            render,
            planar: vec![0.0; BLOCK * CHANNELS],
            interleaved: vec![0.0; BLOCK * CHANNELS],
        }));
        let state = self.state.clone();
        pump.borrow_mut().top_up(&state);
        let tick = Closure::<dyn FnMut()>::new(move || pump.borrow_mut().top_up(&state));
        let id = posted_every(EVERY, tick.as_ref().unchecked_ref());
        self.timer = Some((id, tick));
        posted_start(&self.state);
        Ok(())
    }

    pub(super) fn stop(&mut self) {
        if let Some((id, _)) = self.timer.take() {
            posted_cancel(id);
            posted_stop(&self.state);
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.stop();
        posted_end(&self.state);
    }
}
