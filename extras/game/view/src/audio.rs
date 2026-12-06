//! A game's audio on the device: the audio systems of its module — those
//! implementing `AudioProcess` or `AudioCommands` — run on the default output
//! device's callback, and the [`AudioLink`] they hand back attaches to the
//! game's scheduler (`Scheduler::attach_audio`) for `send_audio` and the
//! `AudioListener`s; the sounds its Kit cues play on the same callback
//! through a synthesizer of its own, mixed over the systems' output. A game
//! a view runs starts its audio here when its module has audio systems or
//! cues sounds, and a reload swaps the systems on the running device without
//! a gap ([`GameAudio::swap`]). The mixer's load and the music's events come
//! back from the callback without a lock. The audio systems read the
//! process's audio input ([`audio_input`]) as `block.input`: what the app
//! writes there from a capture stream.

pub use viso_game::{AudioFault, AudioInput, AudioLink, AudioStatus, audio_input};
pub use viso_platform::audio::{AudioError, AudioFormat, AudioOutput};

use crate::session::{GameAudioDevice, StartedAudio};
use std::sync::Arc;
use viso_behavior::Module;
use viso_behavior::aot::NativeCode;
use viso_behavior::native::Natives;

use viso_game::kit::music::Timed;
use viso_game::kit::{
    AudioCue, BankSlot, ClipBank, Cue, LoadMeter, MixCue, MixerLoad, Synth, plays_sound,
};
use viso_game::{
    AudioHost, AudioSwap, RealtimeReceiver, RealtimeSender, has_audio_systems, realtime_queue,
};

/// The sound cues waiting for the audio thread at most; more are dropped.
const CUE_CAPACITY: usize = 256;
/// The music events waiting for the game at most; more are dropped.
const MUSIC_CAPACITY: usize = 256;

/// A game's audio rendering on the default output device; dropping it stops
/// it.
#[derive(Debug)]
pub struct GameAudio {
    output: AudioOutput,
    /// What swaps the audio systems the device runs; `None` when it runs
    /// none and only plays the Kit's sounds.
    swap: Option<AudioSwap>,
    cues: RealtimeSender<AudioCue>,
    /// Where a bank of clips waits for the device, and every bank handed
    /// to it the device may still hold: they are let go of here.
    slot: Arc<BankSlot>,
    banks: Vec<Arc<ClipBank>>,
    /// The mixer's load, published by the callback.
    meter: Arc<LoadMeter>,
    /// The sections, bars, beats and cues the music reached.
    music: RealtimeReceiver<Timed>,
}

impl GameAudio {
    /// Starts the audio of `module` on the default output device: its audio
    /// systems, linked against `natives` and running `native` when given,
    /// with the link the rest of the game talks to them through, and the
    /// sounds its Kit cues ([`play`](GameAudioDevice::play)). `None` when the
    /// module has no audio systems and cues no sound, the device left
    /// closed; the link is `None` when it has no audio systems.
    ///
    /// # Errors
    ///
    /// When the target has no audio output, the device does not open or
    /// start, or the audio systems do not build.
    pub fn start(
        module: &Module,
        natives: &Natives,
        native: Option<&'static NativeCode>,
    ) -> Result<Option<(GameAudio, Option<AudioLink>)>, AudioError> {
        let systems = has_audio_systems(module);
        if !systems && !plays_sound(module) {
            return Ok(None);
        }
        let mut output = AudioOutput::open()?;
        let format = output.format();
        let built = if systems {
            AudioHost::new(
                &module.encode(),
                natives,
                native,
                format.channels,
                format.max_frames,
                format.sample_rate,
            )
            .map_err(AudioError::Device)?
        } else {
            None
        };
        let (mut host, link) = match built {
            Some((host, link)) => (Some(host), Some(link)),
            None => (None, None),
        };
        if let Some(host) = &mut host {
            host.attach_input();
        }
        let swap = host.as_ref().map(AudioHost::swapper);
        let (cues, queued) = realtime_queue::<AudioCue>(CUE_CAPACITY);
        let slot = Arc::new(BankSlot::default());
        let taken = Arc::clone(&slot);
        let mut synth = Synth::new(format.sample_rate as f32);
        let meter = synth.meter();
        let (events, music) = realtime_queue::<Timed>(MUSIC_CAPACITY);
        synth.set_music_events(events);
        let channels = format.channels;
        output.start(move |block| {
            match &mut host {
                Some(host) => host.render(block),
                None => block.fill(0.0),
            }
            if let Some(bank) = taken.take() {
                synth.set_bank(bank);
            }
            while let Some(cue) = queued.pop() {
                synth.apply(&cue);
            }
            synth.render_planar(block, channels);
        })?;
        let audio = GameAudio {
            output,
            swap,
            cues,
            slot,
            banks: Vec::new(),
            meter,
            music,
        };
        Ok(Some((audio, link)))
    }

    /// What the device renders.
    pub fn format(&self) -> AudioFormat {
        self.output.format()
    }

    /// Builds the audio systems of `module` on this thread and hands them to
    /// the device, which plays them from its next block on with no gap; the
    /// link stays valid. A module without audio systems silences them; a
    /// device started without audio systems keeps playing only sounds.
    ///
    /// # Errors
    ///
    /// When the systems do not build: the device plays on what it played.
    pub fn swap(&mut self, module: &Module, natives: &Natives) -> Result<(), String> {
        match &self.swap {
            Some(swap) => swap.swap(&module.encode(), natives),
            None => Ok(()),
        }
    }
}

impl GameAudioDevice for GameAudio {
    fn reload(&mut self, module: &Module, natives: &Natives) -> Result<(), String> {
        self.swap(module, natives)
    }

    fn collect(&mut self) {
        if let Some(swap) = &self.swap {
            swap.collect();
        }
        // A bank only this side holds, but the newest, the device let go of.
        let last = self.banks.len().saturating_sub(1);
        let mut i = 0;
        self.banks.retain(|bank| {
            i += 1;
            i - 1 == last || Arc::strong_count(bank) > 1
        });
    }

    fn play(&mut self, cue: Cue) {
        self.cues.push(AudioCue::Play(cue));
    }

    fn mix(&mut self, cue: MixCue) {
        self.cues.push(AudioCue::Mix(cue));
    }

    fn set_bank(&mut self, bank: Arc<ClipBank>) {
        self.slot.publish(&bank);
        self.banks.push(bank);
    }

    fn mixer_load(&self) -> Option<MixerLoad> {
        Some(self.meter.load())
    }

    fn music_event(&mut self) -> Option<Timed> {
        self.music.pop()
    }

    fn pause(&mut self) -> bool {
        self.output.pause()
    }

    fn resume(&mut self) -> Result<(), String> {
        self.output.resume().map_err(|e| e.to_string())
    }
}

/// Starts the audio of a game's `module` on the default output device; a
/// target without one plays it silent.
pub(crate) fn start(
    module: &Module,
    natives: &Natives,
    native: Option<&'static NativeCode>,
) -> Result<Option<StartedAudio>, String> {
    match GameAudio::start(module, natives, native) {
        Ok(started) => {
            Ok(started.map(|(audio, link)| (Box::new(audio) as Box<dyn GameAudioDevice>, link)))
        }
        Err(AudioError::Unsupported) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}
