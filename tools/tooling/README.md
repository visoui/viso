# viso-tooling

The services Viso's tools share. The `viso` command runs them and renders
what they report its own way. It is an internal part of the `viso`
command-line tool (crate `viso-cli`) and is not meant to be used on its
own; install the tool instead:

```bash
cargo install viso-cli
```

What it provides to the tool:

- `build`: how the app is compiled and packaged for a target and a
  profile, shared by `viso build` and `viso run`.
- `dev`: the dev session of `viso run`: the project watcher, the source
  graph and its compiler, the connections to the running apps and their
  control endpoint.
- `inspect`: the client asking a running app what it shows.
- `device` and `toolchain`: the simulators and emulators, and the platform
  toolchains installed on this machine.
- `delivery` and `deploy`: what a package carries, and where a dev
  artifact runs.
- `process`, `atomic`, `interrupt` and `secret`: running programs, writing
  files whole, the user's interrupt, and keeping secrets out of what is
  shown.
- `error`: the exit codes and the codes the services raise; `report`: how
  the services report progress to whatever shows it.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
