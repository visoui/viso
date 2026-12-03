# viso-spirv

A SPIR-V binary module writer. `Module` holds a module's logical sections,
filled in any order and written in the order the specification requires, and
interns types and constants so each distinct one gets one id. `Func` builds a
function body block by block and gathers its `OpVariable`s at the top of the
entry block, where the specification wants them.

This crate is a part of [Viso](https://viso.im), whose shader compiler and
Vulkan backend write their SPIR-V with it. It has no dependencies and no Viso
types, so any program that emits SPIR-V can use it.

```rust
use viso_spirv::{EXEC_MODE_ORIGIN_UPPER_LEFT, EXEC_MODEL_FRAGMENT, Func, Module};

let mut m = Module::new();
let void = m.type_void();
let fn_ty = m.type_function(void, &[]);
let main = Func::new(&mut m, 0, void, fn_ty);
let id = main.id;
main.finish(&mut m, true);
m.entry_point(EXEC_MODEL_FRAGMENT, id, "main", &[]);
m.execution_mode(id, EXEC_MODE_ORIGIN_UPPER_LEFT, &[]);
let bytes = m.finish_bytes();
```

A new `Module` is a SPIR-V 1.0 shader module with the `GLSL.std.450`
extended instructions imported (its id in the `glsl` field, for `Func::ext`). Opcode,
enumerant and `GLSL.std.450` numbers are constants named after the unified
specification (`OP_LOAD`, `SC_UNIFORM`, `CAP_SHADER` and so on).
`khronos_validate` runs `spirv-val` on a module when it is installed, for
tests.

## License

Licensed under the [Mozilla Public License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-MPL). MPL-2.0 applies file by file: an app that links this crate may be under any license, and only changes to this crate's own files are shared when the app ships.
