//! Typed game input: `@derive` checks on enums, the package's `InputMap`
//! constant evaluated at compile time into the module's input schema, and the
//! target-device coverage of its actions.
//!
//! A package declares at most one `const NAME: InputMap<E> = ...`. Its `E`
//! derives `InputAction` (or is `viso::input::InputAction` itself) and is the
//! type every input action of the package has, so `frame.input.pressed(..)`
//! takes an `E`. A package without a map reads the default `InputAction` set.

use std::collections::HashSet;

use viso_behavior::Value;
use viso_behavior::input::{
    INPUT_ACTION_DERIVE, InputAction, InputMap, InputSchema, PadButton, TouchButton,
};
use viso_behavior::native::{NativeId, NativeObject, Services};

use crate::ast::{AstNode, ConstDecl};
use crate::diag::{Diagnostic, Related, Severity};
use crate::hir::infer::{InferCx, TypeEnv};
use crate::resolve::suggest::{Candidate, attach, nearest};
use crate::resolve::{ResolvedRef, SymbolId};
use crate::syntax::{SyntaxKind, SyntaxNode, SyntaxToken, TextRange};

use super::const_eval::ConstEval;
use super::{Declarations, ModuleEnv, ModuleScope, Ty};

/// The input devices the package's targets have, which every action needs a
/// binding for (`E9107`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InputDevices {
    /// A target has gamepads.
    pub gamepad: bool,
    /// A target has a touch screen.
    pub touch: bool,
}

/// The derives the compiler itself defines.
pub(super) const STANDARD_DERIVES: [&str; 4] = ["Eq", "Hash", "StableKey", "Snapshot"];

/// One `InputMap` constant of the package.
pub(super) struct MapDecl {
    /// The constant.
    symbol: SymbolId,
    /// The module declaring it.
    module: usize,
    /// Its name.
    at: TextRange,
    /// The action type its annotation names, and where.
    action: Option<(Ty, TextRange)>,
}

/// The identity of `viso::input::InputMap`.
pub(super) fn input_map() -> NativeId {
    NativeId::of(InputMap::PATH)
}

/// The enum `viso::input::InputAction`.
fn default_action() -> SymbolId {
    crate::resolve::native_enum(InputAction::PATH)
}

/// Records `decl` if it is an `InputMap` constant, with the action type its
/// annotation names.
pub(super) fn collect_map(
    decl: &ConstDecl,
    symbol: SymbolId,
    ty: &Ty,
    scope: &ModuleScope,
    decls: &mut Declarations,
) {
    if !matches!(ty, Ty::Native(id, _) if *id == input_map()) {
        return;
    }
    let (Some(module), Some(name)) = (scope.home, decl.name()) else {
        return;
    };
    let action = decl
        .syntax()
        .children()
        .into_iter()
        .find(|c| c.kind() == SyntaxKind::TypePath)
        .and_then(|path| {
            path.children()
                .into_iter()
                .rfind(|c| c.kind() == SyntaxKind::TypePathSegment)
        })
        .and_then(|segment| {
            segment
                .children()
                .into_iter()
                .find(|c| c.kind() == SyntaxKind::GenericArgs)
        })
        .and_then(|args| {
            args.children()
                .into_iter()
                .find(|c| c.kind() == SyntaxKind::TypePath)
        })
        .map(|arg| (scope.annotation(&arg), arg.text_range()));
    decls.input_maps.push(MapDecl {
        symbol,
        module,
        at: name.text_range(),
        action,
    });
}

/// Whether `ty` is a type input actions may have: an enum deriving
/// `InputAction`, or `InputAction` itself.
fn is_action_type(ty: &Ty, decls: &Declarations) -> bool {
    match ty {
        Ty::Named(e, ..) => decls.input_derives.contains(e) || *e == default_action(),
        _ => false,
    }
}

/// The type of the package's input actions: the action type of its first
/// `InputMap`, unknown when that names no action type (so its uses raise no
/// further errors), or `InputAction` when it declares none.
pub(super) fn action_type(decls: &Declarations) -> Ty {
    match decls.input_maps.first() {
        Some(map) => match &map.action {
            Some((ty, _)) if is_action_type(ty, decls) => ty.clone(),
            _ => Ty::Unknown,
        },
        None => Ty::named(default_action()),
    }
}

/// Checks the `@derive(..)` attributes `derives` of the enum or record
/// `decl`: each names a standard derive or one a native library declares
/// (`E2001` otherwise), and a library derive holds the type to its rules
/// ([`super::derives::check`]).
pub(super) fn check_derives(
    decl: &SyntaxNode,
    derives: Vec<(SyntaxNode, Vec<Option<SyntaxToken>>)>,
    env: &ModuleEnv<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let symbol = env.scope.declared.get(&decl.text_range()).copied();
    for (attr, names) in derives {
        if names.is_empty() {
            diagnostics.push(Diagnostic::error(
                "E2001",
                attr.text_range(),
                "`@derive` names the traits to derive",
            ));
        }
        for name in names {
            let Some(name) = name else {
                diagnostics.push(Diagnostic::error(
                    "E2001",
                    attr.text_range(),
                    "each argument of `@derive` is the name of a trait",
                ));
                continue;
            };
            let text = name.text();
            if STANDARD_DERIVES.contains(&text.as_str()) {
                continue;
            }
            let Some(derive) = env.natives.derive(&text) else {
                let schema = env.natives.derives().map(|d| d.name);
                let candidates = STANDARD_DERIVES
                    .into_iter()
                    .chain(schema)
                    .map(|name| Candidate {
                        name,
                        declared_at: None,
                    });
                let mut diagnostic = Diagnostic::error(
                    "E2001",
                    name.text_range(),
                    format!("there is no derive `{text}`"),
                );
                attach(
                    &mut diagnostic,
                    name.text_range(),
                    &nearest(&text, candidates),
                );
                diagnostics.push(diagnostic);
                continue;
            };
            if let Some(symbol) = symbol {
                super::derives::check(derive, symbol, name.text_range(), env, diagnostics);
            }
        }
    }
}

/// Lowers `decl` if it is an `InputMap` constant. The first of the package
/// becomes its input schema: its action type must derive `InputAction`
/// (`E2201`), its value evaluates at compile time from literals, enum
/// variants and `@const` natives (`E2501` for anything else, `E2112` when a
/// native rejects its arguments), and each action needs a binding on every
/// device the targets have (`E9107`, a warning). Any later one is `E2202`.
pub(super) fn lower_map(
    decl: &ConstDecl,
    refs: &[ResolvedRef],
    env: &ModuleEnv<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let Some(symbol) = env.scope.declared.get(&decl.syntax().text_range()).copied() else {
        return;
    };
    let maps = &env.decls.input_maps;
    let Some(index) = maps.iter().position(|m| m.symbol == symbol) else {
        return;
    };
    let map = &maps[index];
    if index > 0 {
        let first = &maps[0];
        let mut diagnostic = Diagnostic::error(
            "E2202",
            map.at,
            "the package already declares its input map: one `InputMap` maps every action",
        );
        if first.module == map.module {
            diagnostic
                .related
                .push(Related::new(first.at, "the input map is declared here"));
        }
        diagnostics.push(diagnostic);
        return;
    }
    let Some((action, action_at)) = &map.action else {
        diagnostics.push(Diagnostic::error(
            "E2201",
            map.at,
            "an `InputMap` names the enum it maps: `InputMap<Action>`",
        ));
        return;
    };
    if !is_action_type(action, env.decls) {
        if !action.has_unknown() {
            let mut diagnostic = Diagnostic::error(
                "E2201",
                *action_at,
                "an `InputMap` maps an enum that derives `InputAction`",
            );
            diagnostic
                .notes
                .push(format!("add `@derive({INPUT_ACTION_DERIVE})` to the enum"));
            diagnostics.push(diagnostic);
        }
        return;
    }
    let (name, actions): (String, Vec<String>) = match action {
        Ty::Named(e, ..) => (
            env.type_name(*e).unwrap_or_default().to_owned(),
            env.enum_variants(*e)
                .unwrap_or_default()
                .iter()
                .map(|v| v.name.clone())
                .collect(),
        ),
        _ => (
            "InputAction".to_owned(),
            InputAction::VARIANTS
                .iter()
                .map(|&v| v.to_owned())
                .collect(),
        ),
    };
    if actions.is_empty() {
        diagnostics.push(Diagnostic::error(
            "E2201",
            *action_at,
            format!("`{name}` declares no action to map"),
        ));
        return;
    }
    let Some(value) = decl.value() else {
        return;
    };
    let mut cx = InferCx::new(refs, env);
    let ty = cx.infer_promoted(&value, &Ty::native(input_map()));
    if ty.has_unknown()
        || cx
            .diagnostics()
            .iter()
            .any(|d| d.severity == Severity::Error)
    {
        // `check_const` reported the value's errors.
        return;
    }
    let mut services = Services::default();
    let mut eval = ConstEval::strict(&cx, env, &mut services);
    let evaluated = eval.expr(&value);
    let errors = eval.diagnostics;
    if !errors.is_empty() {
        diagnostics.extend(errors);
        return;
    }
    let Some(Value::Handle(handle)) = evaluated else {
        return;
    };
    let Some(map_value) = handle.get::<InputMap>() else {
        return;
    };
    let bindings = map_value.bindings.clone();
    check_devices(
        &name,
        &actions,
        &bindings,
        map.at,
        env.decls.profile.devices,
        diagnostics,
    );
    env.behavior.borrow_mut().input(InputSchema {
        name: name.into(),
        actions: actions.into_iter().map(Into::into).collect(),
        bindings,
    });
}

/// `E9107` for each action without a binding on a device the targets have.
fn check_devices(
    name: &str,
    actions: &[String],
    bindings: &viso_behavior::input::InputBindings,
    at: TextRange,
    devices: InputDevices,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let pads: HashSet<u32> = bindings.pads.iter().map(|(_, a)| a.0).collect();
    let touches: HashSet<u32> = bindings.touches.iter().map(|(_, a)| a.0).collect();
    for (i, action) in actions.iter().enumerate() {
        let i = i as u32;
        let missing = [
            (
                devices.gamepad && !pads.contains(&i),
                "gamepad",
                "pad",
                PadButton::PATH,
            ),
            (
                devices.touch && !touches.contains(&i),
                "touch",
                "touch",
                TouchButton::PATH,
            ),
        ];
        for (_, device, method, path) in missing.into_iter().filter(|m| m.0) {
            let button = path.rsplit("::").next().unwrap_or(path);
            let mut diagnostic = Diagnostic::warning(
                "E9107",
                at,
                format!(
                    "`{name}::{action}` has no {device} binding, and a target has {device} input"
                ),
            );
            diagnostic
                .notes
                .push(format!("add `.{method}({button}::..., {name}::{action})`"));
            diagnostics.push(diagnostic);
        }
    }
}
