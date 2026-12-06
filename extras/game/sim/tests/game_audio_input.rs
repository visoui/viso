//! The process's audio input reaches an `AudioProcess` hook as
//! `block.input`: one writer and one host at a time, a mono capture on
//! both channels, the frames beyond two blocks and the largest write
//! dropped so the input does not lag, and silence once it runs dry.

use std::rc::Rc;

use viso_behavior::Module;
use viso_dsl::frontend::{Origin, compile_file_for};
use viso_dsl::hir::TargetProfile;
use viso_game::{AudioHost, audio_input};

const ECHO: &str = r#"
import viso::game::{AudioProcess, AudioBlock};

export system Echo implements AudioProcess {
    action audio_process(block: AudioBlock) {
        for f in 0..block.frames() {
            for c in 0..block.channels() {
                block.write(c, f, block.input(c, f));
            }
        }
    }
}
"#;

fn module() -> Rc<Module> {
    let compiled = compile_file_for(
        ECHO,
        &Origin {
            package: "app".to_owned(),
            module: vec!["echo".to_owned()],
            language: None,
            ..Default::default()
        },
        viso_game::natives(),
        TargetProfile::default(),
    );
    let errors: Vec<_> = compiled.errors().collect();
    assert!(errors.is_empty(), "{errors:#?}");
    Rc::new(compiled.behavior.bytecode().expect("verified bytecode"))
}

fn echo_host() -> AudioHost {
    AudioHost::new(
        &module().encode(),
        &viso_game::natives(),
        None,
        2,
        16,
        48_000.0,
    )
    .expect("builds")
    .expect("has audio systems")
    .0
}

/// One block of `host`, channel-major.
fn render(host: &mut AudioHost) -> Vec<f32> {
    let mut block = vec![1.0f32; 2 * 16];
    host.render(&mut block);
    block
}

#[test]
fn what_the_input_hears_reaches_the_hook_without_lagging() {
    let mut host = echo_host();
    assert!(
        render(&mut host).iter().all(|&s| s == 0.0),
        "silent unattached"
    );
    assert!(host.attach_input());
    assert!(host.attach_input(), "attached already");
    let mut other = echo_host();
    assert!(!other.attach_input(), "one host reads the input");

    let mut input = audio_input().expect("the writer");
    assert!(audio_input().is_none(), "one writer at a time");
    let ramp: Vec<f32> = (0..64 * 21).map(|i| i as f32).collect();
    input.write(&ramp[..64], 1, 48_000.0);
    let block = render(&mut host);
    let expected: Vec<f32> = (0..16).map(|i| i as f32).collect();
    assert_eq!(block[..16], expected, "the left channel");
    assert_eq!(block[16..], expected, "the mono capture on the right too");

    // Twenty writes more: all but two blocks and one write's worth go.
    for write in ramp[64..].chunks(64) {
        input.write(write, 1, 48_000.0);
    }
    let block = render(&mut host);
    let newest = 64.0 * 21.0 - 2.0;
    assert_eq!(block[0], newest - (2.0 * 16.0 + 64.0) + 1.0, "{block:?}");
    assert!(block[..16].windows(2).all(|w| w[1] == w[0] + 1.0));

    for _ in 0..6 {
        render(&mut host);
    }
    assert!(render(&mut host).iter().all(|&s| s == 0.0), "run dry");
    assert_eq!(input.dropped(), 0);

    drop(input);
    assert!(
        audio_input().is_some(),
        "a dropped writer is handed out again"
    );
    drop(host);
    assert!(other.attach_input(), "a dropped host lets another read");
}
