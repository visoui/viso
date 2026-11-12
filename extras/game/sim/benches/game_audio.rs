//! The mixer's cost a block: 32 looped clip voices rendered into 512
//! stereo frames, the clips decoded or kept as IMA ADPCM and decoded as
//! they play; and the same with the reverb on.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use viso_game::kit::clip::{decode_wav, encode_wav_ima, encode_wav16};
use viso_game::kit::{AudioCue, Bus, ClipBank, Cue, MixCue, Sound, Synth};

fn synth(bytes: &[u8], reverb: bool) -> Synth {
    let hum: ClipBank = ClipBank::new([(1, decode_wav(bytes).expect("a clip"))]);
    let mut synth = Synth::new(48000.0);
    synth.set_bank(Arc::new(hum));
    if reverb {
        synth.apply(&AudioCue::Mix(MixCue::Reverb {
            wet: 0.4,
            seconds: 2.0,
        }));
    }
    for k in 0..32 {
        synth.play(&Cue {
            gain: 0.03,
            send: 0.3,
            pitch: 0.8 + 0.01 * k as f32,
            ..Cue::new(
                Sound::Clip {
                    id: 1,
                    looped: true,
                    fade: 0.0,
                },
                Bus::SFX,
            )
        });
    }
    synth
}

fn bench(c: &mut Criterion) {
    let samples: Vec<f32> = (0..44100 * 2)
        .map(|i| ((i / 2) as f32 * 0.05).sin() * 0.5)
        .collect();
    let cases = [
        ("audio/block_pcm", encode_wav16(44100, 2, &samples), false),
        (
            "audio/block_ima",
            encode_wav_ima(44100, 2, &samples, 1024),
            false,
        ),
        (
            "audio/block_pcm_reverb",
            encode_wav16(44100, 2, &samples),
            true,
        ),
    ];
    for (name, bytes, reverb) in cases {
        let mut s = synth(&bytes, reverb);
        let mut out = vec![0.0f32; 512 * 2];
        c.bench_function(name, |b| {
            b.iter(|| {
                out.fill(0.0);
                s.render(black_box(&mut out), 2);
            })
        });
    }
}

criterion_group!(benches, bench);
criterion_main!(benches);
