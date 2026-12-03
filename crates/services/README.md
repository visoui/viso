# viso-services

The OS services Viso's UI calls: opening a URL in the app that handles it
(`Launcher`), playing haptic feedback (`Haptics`), and where an app keeps
what it carries between runs (`app_data_dir`, `documents_dir`, and
`LocalStorage` on the web). Each service is a small trait with one
implementation per OS and a recording `Mock` for tests, so app code has no
`cfg(target_os)` branches. A call returns at once; an answer that needs the
OS arrives later through a `Reply`, a future a task awaits. File dialogs,
sharing, notifications and secure storage are not part of the core; they
are separate extension crates.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which re-exports it as
`viso::services` and gives every handler `cx.services()`; depend on this one
directly only to implement a service or to call these outside a Viso app.

```rust
use viso_services::{Call, Haptic, Mock};

let mock = Mock::new();
let services = mock.services();
services.haptics().play(Haptic::Light).unwrap();
let _opened = services.launcher().open_url("https://viso.im/");
assert_eq!(
    mock.calls(),
    [Call::Haptic(Haptic::Light), Call::OpenUrl("https://viso.im/".into())],
);
```

`Services::system(app)` holds this OS's implementations,
`Services::unsupported()` answers `ServiceError::Unsupported` to every call,
and `with_haptics` and `with_launcher` replace one service.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
