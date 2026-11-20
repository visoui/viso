//! The simulation thread where there are no threads (a Web build without
//! shared memory): a type with no value, whose [`spawn`](SimThread::spawn)
//! refuses, so a host takes the inline executor and every other method is
//! never reached.

use std::boxed::Box;
use std::string::String;
use std::sync::Arc;
use std::vec::Vec;

use viso_behavior::Vm;
use viso_behavior::input::{InputAxis, Key, PadButton, PadStick, TouchButton};

use crate::profile::TickProfile;
use crate::{Clock, GameCounters, Scheduler, SystemFault};

/// What makes a VM for either side of a threaded game.
pub type MakeVm = Arc<dyn Fn() -> Result<Vm, String> + Send + Sync>;

/// The interpolation a late frame shows at.
pub const LATE_ALPHA: f32 = 0.999;

/// The ticks sent and not yet published at most.
pub const MAX_IN_FLIGHT: u64 = 2;

/// What would start a simulation thread.
pub type Spawner = fn(String, Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()>;

/// No simulation thread: this target has no threads.
pub enum SimThread {}

impl SimThread {
    /// Does nothing: this target starts no thread.
    pub fn set_spawner(_spawner: Spawner) {}

    pub fn take_start_error(&mut self) -> Option<String> {
        match *self {}
    }

    /// Refuses: this target runs games on the inline executor.
    ///
    /// # Errors
    ///
    /// Always.
    pub fn spawn(
        make: MakeVm,
        start: impl FnOnce(Vm) -> Result<Scheduler, String> + Send + 'static,
    ) -> Result<SimThread, String> {
        let _ = (make, start);
        Err("this target has no threads: a game runs on the inline executor".into())
    }

    pub fn frame(&mut self, _wall_dt: f64) -> u32 {
        match *self {}
    }

    pub fn frame_caught_up(&mut self, _wall_dt: f64) -> u32 {
        match *self {}
    }

    pub fn catch_up(&mut self) {
        match *self {}
    }

    pub fn settle(&mut self) {
        match *self {}
    }

    pub fn reload(&mut self, _make: MakeVm) {
        match *self {}
    }

    pub fn take_reload_errors(&mut self) -> Vec<String> {
        match *self {}
    }

    pub fn run(&mut self, _f: impl FnOnce(&mut Scheduler) + Send + 'static) {
        match *self {}
    }

    pub fn with<R: Send + 'static>(
        &mut self,
        _f: impl FnOnce(&mut Scheduler) -> R + Send + 'static,
    ) -> R {
        match *self {}
    }

    pub fn set_profiling(&mut self, _on: bool) -> Option<std::time::Instant> {
        match *self {}
    }

    pub fn take_profile(&mut self) -> TickProfile {
        match *self {}
    }

    pub fn clock(&self) -> &Clock {
        match *self {}
    }

    pub fn clock_mut(&mut self) -> &mut Clock {
        match *self {}
    }

    pub fn presenter(&self) -> &Scheduler {
        match *self {}
    }

    pub fn presenter_mut(&mut self) -> &mut Scheduler {
        match *self {}
    }

    pub fn present_with(&mut self, _plugins: impl IntoIterator<Item = Box<dyn crate::Plugin>>) {
        match *self {}
    }

    pub fn shown_tick(&self) -> u64 {
        match *self {}
    }

    pub fn counters(&self) -> GameCounters {
        match *self {}
    }

    pub fn take_faults(&mut self) -> Vec<SystemFault> {
        match *self {}
    }

    pub fn key(&mut self, _key: Key, _down: bool) {
        match *self {}
    }

    pub fn pad(&mut self, _button: PadButton, _down: bool) {
        match *self {}
    }

    pub fn stick(&mut self, _stick: PadStick, _x: f64, _y: f64) {
        match *self {}
    }

    pub fn axis(&mut self, _axis: InputAxis, _value: f64) {
        match *self {}
    }

    pub fn touch(&mut self, _button: TouchButton, _down: bool) {
        match *self {}
    }

    pub fn stop(&mut self) {
        match *self {}
    }
}
