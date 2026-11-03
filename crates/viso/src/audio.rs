//! A game's audio on the device: the audio systems of its module — those
//! implementing `AudioProcess` or `AudioCommands` — run on the default output
//! device's callback, and the [`AudioLink`] they hand back attaches to the
//! game's scheduler (`Scheduler::attach_audio`) for `send_audio` and the
//! `AudioListener`s; the sounds its Kit cues play on the same callback
//! through a synthesizer of its own, mixed over the systems' output. A game
//! a view runs starts its audio here when its module has audio systems or
//! cues sounds, and a reload swaps the systems on the running device without
//! a gap ([`GameAudio::swap`]).

pub use viso_behavior::game::{AudioFault, AudioLink, AudioStatus};
pub use viso_platform::audio::{AudioError, AudioFormat, AudioOutput};

use viso_behavior::Module;
use viso_behavior::aot::NativeCode;
use viso_behavior::game::kit::{Cue, Synth, plays_sound};
use viso_behavior::game::{
    AudioHost, AudioSwap, RealtimeSender, has_audio_systems, realtime_queue,
};
use viso_behavior::native::Natives;
use viso_view::GameAudioDevice;

/// The sound cues waiting for the audio thread at most; more are dropped.
const CUE_CAPACITY: usize = 256;

/// A game's audio rendering on the default output device; dropping it stops
/// it.
#[derive(Debug)]
pub struct GameAudio {
    output: AudioOutput,
    /// What swaps the audio systems the device runs; `None` when it runs
    /// none and only plays the Kit's sounds.
    swap: Option<AudioSwap>,
    cues: RealtimeSender<Cue>,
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
        let swap = host.as_ref().map(AudioHost::swapper);
        let (cues, queued) = realtime_queue::<Cue>(CUE_CAPACITY);
        let mut synth = Synth::new(format.sample_rate as f32);
        let channels = format.channels;
        output.start(move |block| {
            match &mut host {
                Some(host) => host.render(block),
                None => block.fill(0.0),
            }
            while let Some(cue) = queued.pop() {
                synth.play(&cue);
            }
            synth.render_planar(block, channels);
        })?;
        Ok(Some((GameAudio { output, swap, cues }, link)))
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
    }

    fn play(&mut self, cue: Cue) {
        self.cues.push(cue);
    }

    fn pause(&mut self) -> bool {
        self.output.pause()
    }

    fn resume(&mut self) -> Result<(), String> {
        self.output.resume().map_err(|e| e.to_string())
    }
}

thread_local! {
    /// Whether this thread's games may play on the default output device.
    static ALLOWED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Lets the games this thread's views run play on the default output device,
/// once a view mounting a game links it ([`link`]).
pub(crate) fn allow() {
    ALLOWED.set(true);
}

/// Starts the audio of the games this thread's views run on the default
/// output device, if [`allow`]ed. Called where a game mounts, so only an app
/// that can run a game links the audio host.
pub(crate) fn link() {
    if ALLOWED.get() {
        install();
    }
}

/// Starts the audio of the games this thread's views run on the default
/// output device; a target without one plays them silent.
fn install() {
    viso_view::install_game_audio(Some(|module, natives, native| {
        match GameAudio::start(module, natives, native) {
            Ok(started) => Ok(
                started.map(|(audio, link)| (Box::new(audio) as Box<dyn GameAudioDevice>, link))
            ),
            Err(AudioError::Unsupported) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }));
}
