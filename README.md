<div align="center">

# Viso

### One framework. Endless possibilities.

**Build beautiful apps. Create immersive games. Bring your ideas to life.**

Viso is an open-source, Rust-powered framework for building cross-platform applications,
games, and interactive experiences with a unified development ecosystem.

[Website](https://viso.im) · [API Reference](https://docs.rs/viso/latest/viso/) · [Get Started](#get-started) · [Crates](#explore-the-ecosystem) · [Extensions](https://github.com/visoui/viso-ext) · [Contribute](#build-with-us)

[![Stars](https://img.shields.io/github/stars/visoui/viso?style=flat-square&logo=github&color=EAB308)](https://github.com/visoui/viso/stargazers)
[![Forks](https://img.shields.io/github/forks/visoui/viso?style=flat-square&logo=github&color=64748B)](https://github.com/visoui/viso/forks)
[![Watchers](https://img.shields.io/github/watchers/visoui/viso?style=flat-square&logo=github&color=64748B)](https://github.com/visoui/viso/watchers)
[![Contributors](https://img.shields.io/github/contributors/visoui/viso?style=flat-square&color=64748B)](https://github.com/visoui/viso/graphs/contributors)

[![Viso version](https://img.shields.io/crates/v/viso?style=flat-square&label=viso&logo=rust&color=0F766E)](https://crates.io/crates/viso)
[![Downloads](https://img.shields.io/crates/d/viso?style=flat-square&color=0F766E)](https://crates.io/crates/viso)
[![CLI version](https://img.shields.io/crates/v/viso-cli?style=flat-square&label=viso-cli&logo=rust&color=0F766E)](https://crates.io/crates/viso-cli)
[![docs.rs](https://img.shields.io/docsrs/viso?style=flat-square&logo=docs.rs&color=0F766E)](https://docs.rs/viso)
[![Last commit](https://img.shields.io/github/last-commit/visoui/viso?style=flat-square&color=64748B)](https://github.com/visoui/viso/commits/)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue?style=flat-square)](#license)

**Desktop · Mobile · Web · Games**

</div>

<!-- Showcase: insert an existing, verified Viso screenshot or short demo GIF here.
     Prefer one wide image showing a desktop app, mobile app and interactive scene.
     Do not publish placeholder imagery or unverified asset paths. -->

---

## A new canvas for software

What if the tools you use to build a desktop application could also help you create a mobile experience, a rich web interface, or an interactive 3D world?

Viso brings these creative possibilities into a shared ecosystem. It combines a Rust foundation, a declarative `.vs` language, graphics, application tooling, and a growing collection of reusable components.

From your first interface to a full-featured application, Viso is designed to give you room to grow without losing control over what you build.

## Why Viso?

<table>
<tr>
<td width="50%" valign="top">
<h3>01 · Build across platforms</h3>
<p>Develop for desktop, mobile and the web with a shared framework. Choose the target that fits your experience instead of starting from a different UI stack every time.</p>
</td>
<td width="50%" valign="top">
<h3>02 · Declarative by design</h3>
<p>Express interfaces and behaviour in Viso's <code>.vs</code> language, with compiler-backed tooling for formatting, navigation and editor assistance.</p>
</td>
</tr>
<tr>
<td width="50%" valign="top">
<h3>03 · Graphics at the core</h3>
<p>Go beyond conventional interface controls. Work with GPU-backed graphics, vector shapes, gradients, images and 3D content.</p>
</td>
<td width="50%" valign="top">
<h3>04 · More than applications</h3>
<p>Explore interactive worlds with the Game Profile, including fixed-step simulation, replay and headless testing.</p>
</td>
</tr>
<tr>
<td width="50%" valign="top">
<h3>05 · A connected workflow</h3>
<p>Build, run, inspect and package applications using the Viso command-line tools, with platform-specific delivery support.</p>
</td>
<td width="50%" valign="top">
<h3>06 · An extensible Rust ecosystem</h3>
<p>Bring together editors, charts, document export and other optional capabilities through modular crates. Use the pieces your project needs.</p>
</td>
</tr>
</table>

## Build what you imagine

| Create | Explore |
| :--- | :--- |
| **Desktop & mobile apps** | Productivity software, utilities, creative tools and custom interfaces. |
| **Web experiences** | Interactive browser applications, including DOM-based and hybrid rendering approaches. |
| **Games & simulations** | Interactive worlds, gameplay systems, deterministic simulation and networked sessions. |
| **Data & visualisation** | Charts, dashboards, monitoring tools and rich data-driven experiences. |
| **Developer tools** | Code editors, language tooling, structured editors and custom workspaces. |
| **Documents & graphics** | Paginated PDF export, vector graphics and visual content. |

## Across platforms

<div align="center">

![macOS](https://img.shields.io/badge/macOS-18181B?style=flat-square&logo=apple&logoColor=white)
![Windows](https://img.shields.io/badge/Windows-0078D4?style=flat-square&logoColor=white)
![Linux](https://img.shields.io/badge/Linux-FCC624?style=flat-square&logo=linux&logoColor=black)
![iOS](https://img.shields.io/badge/iOS-18181B?style=flat-square&logo=apple&logoColor=white)
![Android](https://img.shields.io/badge/Android-3DDC84?style=flat-square&logo=android&logoColor=black)
![Web](https://img.shields.io/badge/Web-0F766E?style=flat-square&logo=webassembly&logoColor=white)

</div>

Viso's tooling covers these target families. Platform-specific prerequisites, rendering capabilities and packaging requirements may vary; consult the documentation for your target.

## Get started

Install the Viso CLI using Cargo:

```sh
cargo install viso-cli
```

Explore the available commands:

```sh
viso --help
```

For an existing Rust project, the core framework is also available on crates.io:

```sh
cargo add viso
```

| Resource | Description |
| :--- | :--- |
| [Official website](https://viso.im) | Explore Viso and its ecosystem. |
| [Rust API documentation](https://docs.rs/viso) | Discover the framework's public API. |
| [CLI package](https://crates.io/crates/viso-cli) | Installation and release information for the Viso command. |
| [Source code](https://github.com/visoui/viso) | Explore the framework and follow development. |

## Explore the ecosystem

Viso is a modular Rust ecosystem, not a single monolithic library. Start with [`viso`](https://crates.io/crates/viso) for applications or [`viso-cli`](https://crates.io/crates/viso-cli) for development; add the specialized libraries your project needs. The lower-level crates are listed to make the framework architecture discoverable, not because every application must depend on them directly.

Each package links to crates.io, with live release and all-time download badges and its Rust API documentation.

### Core framework & application runtime

The foundations that turn application state into interactive experiences.

| Crate | What it does | Version | Downloads | API |
| :--- | :--- | :---: | :---: | :---: |
| [`viso`](https://crates.io/crates/viso) | Framework facade and application entry point; brings the main UI stack together. | [![Version](https://img.shields.io/crates/v/viso?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso) | [![Downloads](https://img.shields.io/crates/d/viso?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso) | [Docs](https://docs.rs/viso/latest/) |
| [`viso-runtime`](https://crates.io/crates/viso-runtime) | Application event loop, frame scheduling, timers, task completion and animation timing. | [![Version](https://img.shields.io/crates/v/viso-runtime?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-runtime) | [![Downloads](https://img.shields.io/crates/d/viso-runtime?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-runtime) | [Docs](https://docs.rs/viso-runtime/latest/) |
| [`viso-platform`](https://crates.io/crates/viso-platform) | OS windows and surfaces, input, clipboard, lifecycle, accessibility hooks and headless backend. | [![Version](https://img.shields.io/crates/v/viso-platform?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-platform) | [![Downloads](https://img.shields.io/crates/d/viso-platform?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-platform) | [Docs](https://docs.rs/viso-platform/latest/) |
| [`viso-ui`](https://crates.io/crates/viso-ui) | Retained UI tree, state, targeted invalidation, layout, input, animation and themes. | [![Version](https://img.shields.io/crates/v/viso-ui?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-ui) | [![Downloads](https://img.shields.io/crates/d/viso-ui?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-ui) | [Docs](https://docs.rs/viso-ui/latest/) |
| [`viso-view`](https://crates.io/crates/viso-view) | Mounts compiled views and connects behavior, reactive state and event handlers. | [![Version](https://img.shields.io/crates/v/viso-view?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-view) | [![Downloads](https://img.shields.io/crates/d/viso-view?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-view) | [Docs](https://docs.rs/viso-view/latest/) |
| [`viso-widgets`](https://crates.io/crates/viso-widgets) | Official UI kit: controls, navigation, overlays, virtual lists, grids and adaptive layouts. | [![Version](https://img.shields.io/crates/v/viso-widgets?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-widgets) | [![Downloads](https://img.shields.io/crates/d/viso-widgets?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-widgets) | [Docs](https://docs.rs/viso-widgets/latest/) |
| [`viso-services`](https://crates.io/crates/viso-services) | UI-facing system services, including haptics, URL opening and persistence; mock implementations for tests. | [![Version](https://img.shields.io/crates/v/viso-services?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-services) | [![Downloads](https://img.shields.io/crates/d/viso-services?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-services) | [Docs](https://docs.rs/viso-services/latest/) |
| [`viso-dom`](https://crates.io/crates/viso-dom) | Browser DOM runtime for web-dom and shared behavior for hybrid web targets. | [![Version](https://img.shields.io/crates/v/viso-dom?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-dom) | [![Downloads](https://img.shields.io/crates/d/viso-dom?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-dom) | [Docs](https://docs.rs/viso-dom/latest/) |

### Declarative language & compiler

The typed toolchain behind `.vs` views and application behavior.

| Crate | What it does | Version | Downloads | API |
| :--- | :--- | :---: | :---: | :---: |
| [`viso-dsl`](https://crates.io/crates/viso-dsl) | Parses and type-checks `.vs`, lowers views and behavior, and generates hot-reload metadata. | [![Version](https://img.shields.io/crates/v/viso-dsl?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-dsl) | [![Downloads](https://img.shields.io/crates/d/viso-dsl?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-dsl) | [Docs](https://docs.rs/viso-dsl/latest/) |
| [`viso-lexer`](https://crates.io/crates/viso-lexer) | Lossless `.vs` tokenizer with source ranges and recoverable lexical errors. | [![Version](https://img.shields.io/crates/v/viso-lexer?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-lexer) | [![Downloads](https://img.shields.io/crates/d/viso-lexer?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-lexer) | [Docs](https://docs.rs/viso-lexer/latest/) |
| [`viso-behavior`](https://crates.io/crates/viso-behavior) | Verified behavior bytecode and virtual machine for component actions, state and computed values. | [![Version](https://img.shields.io/crates/v/viso-behavior?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-behavior) | [![Downloads](https://img.shields.io/crates/d/viso-behavior?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-behavior) | [Docs](https://docs.rs/viso-behavior/latest/) |
| [`viso-schema`](https://crates.io/crates/viso-schema) | Shared data contract between the compiler and runtime, independent of rendering. | [![Version](https://img.shields.io/crates/v/viso-schema?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-schema) | [![Downloads](https://img.shields.io/crates/d/viso-schema?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-schema) | [Docs](https://docs.rs/viso-schema/latest/) |
| [`viso-ui-macros`](https://crates.io/crates/viso-ui-macros) | Compile-time `ui!`, `component!` and `view!` entry points for Rust applications. | [![Version](https://img.shields.io/crates/v/viso-ui-macros?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-ui-macros) | [![Downloads](https://img.shields.io/crates/d/viso-ui-macros?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-ui-macros) | [Docs](https://docs.rs/viso-ui-macros/latest/) |
| [`viso-macros`](https://crates.io/crates/viso-macros) | Derives and build-time helpers for native data, binary codecs, GPU layouts and embedded fonts. | [![Version](https://img.shields.io/crates/v/viso-macros?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-macros) | [![Downloads](https://img.shields.io/crates/d/viso-macros?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-macros) | [Docs](https://docs.rs/viso-macros/latest/) |
| [`viso-diag`](https://crates.io/crates/viso-diag) | Common source spans, compiler diagnostics, related locations and suggested fixes. | [![Version](https://img.shields.io/crates/v/viso-diag?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-diag) | [![Downloads](https://img.shields.io/crates/d/viso-diag?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-diag) | [Docs](https://docs.rs/viso-diag/latest/) |

### Graphics, rendering & media

From GPU resources to vector graphics, typography, images and video.

| Crate | What it does | Version | Downloads | API |
| :--- | :--- | :---: | :---: | :---: |
| [`viso-gpu`](https://crates.io/crates/viso-gpu) | GPU rendering hardware interface: devices, queues, textures, pipelines and surfaces. | [![Version](https://img.shields.io/crates/v/viso-gpu?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-gpu) | [![Downloads](https://img.shields.io/crates/d/viso-gpu?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-gpu) | [Docs](https://docs.rs/viso-gpu/latest/) |
| [`viso-gpu-abi`](https://crates.io/crates/viso-gpu-abi) | Backend-independent GPU resource descriptors, shader interfaces and typed layouts. | [![Version](https://img.shields.io/crates/v/viso-gpu-abi?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-gpu-abi) | [![Downloads](https://img.shields.io/crates/d/viso-gpu-abi?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-gpu-abi) | [Docs](https://docs.rs/viso-gpu-abi/latest/) |
| [`viso-render`](https://crates.io/crates/viso-render) | Paint primitives, batching, atlases, clipping, effects and render-graph scheduling. | [![Version](https://img.shields.io/crates/v/viso-render?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-render) | [![Downloads](https://img.shields.io/crates/d/viso-render?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-render) | [Docs](https://docs.rs/viso-render/latest/) |
| [`viso-shader`](https://crates.io/crates/viso-shader) | Typed shader compilation, validation and backend code generation. | [![Version](https://img.shields.io/crates/v/viso-shader?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-shader) | [![Downloads](https://img.shields.io/crates/d/viso-shader?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-shader) | [Docs](https://docs.rs/viso-shader/latest/) |
| [`viso-spirv`](https://crates.io/crates/viso-spirv) | Low-level SPIR-V binary module writer. | [![Version](https://img.shields.io/crates/v/viso-spirv?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-spirv) | [![Downloads](https://img.shields.io/crates/d/viso-spirv?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-spirv) | [Docs](https://docs.rs/viso-spirv/latest/) |
| [`viso-text`](https://crates.io/crates/viso-text) | Font resolution, shaping, Unicode paragraph layout and glyph metadata. | [![Version](https://img.shields.io/crates/v/viso-text?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-text) | [![Downloads](https://img.shields.io/crates/d/viso-text?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-text) | [Docs](https://docs.rs/viso-text/latest/) |
| [`viso-glyph-a8`](https://crates.io/crates/viso-glyph-a8) | Shared A8 glyph coverage rasterization and pre-baked font data. | [![Version](https://img.shields.io/crates/v/viso-glyph-a8?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-glyph-a8) | [![Downloads](https://img.shields.io/crates/d/viso-glyph-a8?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-glyph-a8) | [Docs](https://docs.rs/viso-glyph-a8/latest/) |
| [`viso-image`](https://crates.io/crates/viso-image) | Raster image decoding, texture conversion, animation, HDR assets and snapshot comparison. | [![Version](https://img.shields.io/crates/v/viso-image?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-image) | [![Downloads](https://img.shields.io/crates/d/viso-image?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-image) | [Docs](https://docs.rs/viso-image/latest/) |
| [`viso-svg`](https://crates.io/crates/viso-svg) | SVG/SVGZ parsing and normalized vector document representation. | [![Version](https://img.shields.io/crates/v/viso-svg?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-svg) | [![Downloads](https://img.shields.io/crates/d/viso-svg?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-svg) | [Docs](https://docs.rs/viso-svg/latest/) |
| [`viso-media`](https://crates.io/crates/viso-media) | Platform-backed video playback with synchronized audio and frame access. | [![Version](https://img.shields.io/crates/v/viso-media?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-media) | [![Downloads](https://img.shields.io/crates/d/viso-media?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-media) | [Docs](https://docs.rs/viso-media/latest/) |
| [`viso-rig`](https://crates.io/crates/viso-rig) | Model hierarchies, skeletal skins, morphs, animation sampling, poses and inverse kinematics. | [![Version](https://img.shields.io/crates/v/viso-rig?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-rig) | [![Downloads](https://img.shields.io/crates/d/viso-rig?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-rig) | [Docs](https://docs.rs/viso-rig/latest/) |

### Specialized UI & content libraries

Optional building blocks for sophisticated application interfaces and content.

| Crate | What it does | Version | Downloads | API |
| :--- | :--- | :---: | :---: | :---: |
| [`viso-charts`](https://crates.io/crates/viso-charts) | Interactive line, bar, area, scatter, financial, pie, radar and other chart types. | [![Version](https://img.shields.io/crates/v/viso-charts?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-charts) | [![Downloads](https://img.shields.io/crates/d/viso-charts?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-charts) | [Docs](https://docs.rs/viso-charts/latest/) |
| [`viso-code-editor`](https://crates.io/crates/viso-code-editor) | Code editor widget with text editing and language-aware integration. | [![Version](https://img.shields.io/crates/v/viso-code-editor?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-code-editor) | [![Downloads](https://img.shields.io/crates/d/viso-code-editor?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-code-editor) | [Docs](https://docs.rs/viso-code-editor/latest/) |
| [`viso-editors`](https://crates.io/crates/viso-editors) | Gradient, curve, easing, step sequencer, Kanban, rich text and WYSIWYG Markdown editors. | [![Version](https://img.shields.io/crates/v/viso-editors?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-editors) | [![Downloads](https://img.shields.io/crates/d/viso-editors?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-editors) | [Docs](https://docs.rs/viso-editors/latest/) |
| [`viso-terminal`](https://crates.io/crates/viso-terminal) | Terminal emulator widget with VT100/xterm-style parsing, screen cells and input. | [![Version](https://img.shields.io/crates/v/viso-terminal?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-terminal) | [![Downloads](https://img.shields.io/crates/d/viso-terminal?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-terminal) | [Docs](https://docs.rs/viso-terminal/latest/) |
| [`viso-map`](https://crates.io/crates/viso-map) | Interactive vector map view with tile sources, styling, camera movement and tilted 3D views. | [![Version](https://img.shields.io/crates/v/viso-map?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-map) | [![Downloads](https://img.shields.io/crates/d/viso-map?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-map) | [Docs](https://docs.rs/viso-map/latest/) |
| [`viso-latex`](https://crates.io/crates/viso-latex) | LaTeX math parsing, OpenType math layout and retained formula drawing. | [![Version](https://img.shields.io/crates/v/viso-latex?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-latex) | [![Downloads](https://img.shields.io/crates/d/viso-latex?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-latex) | [Docs](https://docs.rs/viso-latex/latest/) |
| [`viso-pdf`](https://crates.io/crates/viso-pdf) | Paginated PDF documents from Viso views, with vector output and text outlines. | [![Version](https://img.shields.io/crates/v/viso-pdf?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-pdf) | [![Downloads](https://img.shields.io/crates/d/viso-pdf?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-pdf) | [Docs](https://docs.rs/viso-pdf/latest/) |
| [`viso-webview`](https://crates.io/crates/viso-webview) | Embeds platform web views with navigation, events and scripting where supported. | [![Version](https://img.shields.io/crates/v/viso-webview?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-webview) | [![Downloads](https://img.shields.io/crates/d/viso-webview?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-webview) | [Docs](https://docs.rs/viso-webview/latest/) |
| [`viso-woff2`](https://crates.io/crates/viso-woff2) | Standalone WOFF2 decompression into TrueType/OpenType font data. | [![Version](https://img.shields.io/crates/v/viso-woff2?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-woff2) | [![Downloads](https://img.shields.io/crates/d/viso-woff2?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-woff2) | [Docs](https://docs.rs/viso-woff2/latest/) |

### Games, simulation & spatial computing

A game runtime and optional kits for physics, worlds, multiplayer and immersive experiences.

| Crate | What it does | Version | Downloads | API |
| :--- | :--- | :---: | :---: | :---: |
| [`viso-game`](https://crates.io/crates/viso-game) | Game Profile: fixed-step simulation, scheduling, world state, replay and headless execution. | [![Version](https://img.shields.io/crates/v/viso-game?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-game) | [![Downloads](https://img.shields.io/crates/d/viso-game?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-game) | [Docs](https://docs.rs/viso-game/latest/) |
| [`viso-game-view`](https://crates.io/crates/viso-game-view) | Connects game sessions to views, 3D viewports, rendering and audio. | [![Version](https://img.shields.io/crates/v/viso-game-view?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-game-view) | [![Downloads](https://img.shields.io/crates/d/viso-game-view?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-game-view) | [Docs](https://docs.rs/viso-game-view/latest/) |
| [`viso-game-rigid`](https://crates.io/crates/viso-game-rigid) | Rigid-body physics integration built on the Box3D port. | [![Version](https://img.shields.io/crates/v/viso-game-rigid?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-game-rigid) | [![Downloads](https://img.shields.io/crates/d/viso-game-rigid?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-game-rigid) | [Docs](https://docs.rs/viso-game-rigid/latest/) |
| [`viso-game-multibody`](https://crates.io/crates/viso-game-multibody) | Articulated multibody dynamics, joints, limits and drives. | [![Version](https://img.shields.io/crates/v/viso-game-multibody?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-game-multibody) | [![Downloads](https://img.shields.io/crates/d/viso-game-multibody?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-game-multibody) | [Docs](https://docs.rs/viso-game-multibody/latest/) |
| [`viso-game-brains`](https://crates.io/crates/viso-game-brains) | Optional game AI and agent behavior kit. | [![Version](https://img.shields.io/crates/v/viso-game-brains?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-game-brains) | [![Downloads](https://img.shields.io/crates/d/viso-game-brains?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-game-brains) | [Docs](https://docs.rs/viso-game-brains/latest/) |
| [`viso-game-race`](https://crates.io/crates/viso-game-race) | Optional racing-game systems and race progression kit. | [![Version](https://img.shields.io/crates/v/viso-game-race?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-game-race) | [![Downloads](https://img.shields.io/crates/d/viso-game-race?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-game-race) | [Docs](https://docs.rs/viso-game-race/latest/) |
| [`viso-game-vehicles`](https://crates.io/crates/viso-game-vehicles) | Roads, waypoint routes and autonomous wheeled vehicle behavior. | [![Version](https://img.shields.io/crates/v/viso-game-vehicles?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-game-vehicles) | [![Downloads](https://img.shields.io/crates/d/viso-game-vehicles?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-game-vehicles) | [Docs](https://docs.rs/viso-game-vehicles/latest/) |
| [`viso-game-weather`](https://crates.io/crates/viso-game-weather) | Simulation-driven weather, atmospheric effects, precipitation and wind. | [![Version](https://img.shields.io/crates/v/viso-game-weather?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-game-weather) | [![Downloads](https://img.shields.io/crates/d/viso-game-weather?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-game-weather) | [Docs](https://docs.rs/viso-game-weather/latest/) |
| [`viso-game-server`](https://crates.io/crates/viso-game-server) | UDP transport, dedicated game servers, clients and relays. | [![Version](https://img.shields.io/crates/v/viso-game-server?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-game-server) | [![Downloads](https://img.shields.io/crates/d/viso-game-server?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-game-server) | [Docs](https://docs.rs/viso-game-server/latest/) |
| [`viso-box3d`](https://crates.io/crates/viso-box3d) | Rust port of Box3D providing low-level 3D collision and rigid-body physics. | [![Version](https://img.shields.io/crates/v/viso-box3d?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-box3d) | [![Downloads](https://img.shields.io/crates/d/viso-box3d?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-box3d) | [Docs](https://docs.rs/viso-box3d/latest/) |
| [`viso-xr`](https://crates.io/crates/viso-xr) | OpenXR headset integration for GLES and Vulkan, with per-eye views and swapchains. | [![Version](https://img.shields.io/crates/v/viso-xr?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-xr) | [![Downloads](https://img.shields.io/crates/d/viso-xr?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-xr) | [Docs](https://docs.rs/viso-xr/latest/) |

### Developer tools & delivery

The tooling that connects project configuration, builds and running applications.

| Crate | What it does | Version | Downloads | API |
| :--- | :--- | :---: | :---: | :---: |
| [`viso-cli`](https://crates.io/crates/viso-cli) | Viso command-line tool for creating, building, running and inspecting projects. | [![Version](https://img.shields.io/crates/v/viso-cli?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-cli) | [![Downloads](https://img.shields.io/crates/d/viso-cli?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-cli) | [Docs](https://docs.rs/viso-cli/latest/) |
| [`viso-lsp`](https://crates.io/crates/viso-lsp) | Language Server Protocol support for `.vs` editing and diagnostics. | [![Version](https://img.shields.io/crates/v/viso-lsp?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-lsp) | [![Downloads](https://img.shields.io/crates/d/viso-lsp?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-lsp) | [Docs](https://docs.rs/viso-lsp/latest/) |
| [`viso-project`](https://crates.io/crates/viso-project) | Project discovery, layered configuration, build identity and output layout. | [![Version](https://img.shields.io/crates/v/viso-project?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-project) | [![Downloads](https://img.shields.io/crates/d/viso-project?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-project) | [Docs](https://docs.rs/viso-project/latest/) |
| [`viso-tooling`](https://crates.io/crates/viso-tooling) | Shared build, development, inspection, device, deployment and release services. | [![Version](https://img.shields.io/crates/v/viso-tooling?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-tooling) | [![Downloads](https://img.shields.io/crates/d/viso-tooling?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-tooling) | [Docs](https://docs.rs/viso-tooling/latest/) |
| [`viso-package`](https://crates.io/crates/viso-package) | Target-specific application packaging and signing infrastructure. | [![Version](https://img.shields.io/crates/v/viso-package?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-package) | [![Downloads](https://img.shields.io/crates/d/viso-package?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-package) | [Docs](https://docs.rs/viso-package/latest/) |
| [`viso-dev-protocol`](https://crates.io/crates/viso-dev-protocol) | CLI-to-runtime development messages for patches, inspection, profiling and headless input replay. | [![Version](https://img.shields.io/crates/v/viso-dev-protocol?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-dev-protocol) | [![Downloads](https://img.shields.io/crates/d/viso-dev-protocol?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-dev-protocol) | [Docs](https://docs.rs/viso-dev-protocol/latest/) |

### Shared foundations

Small reusable infrastructure crates that keep the framework layers decoupled.

| Crate | What it does | Version | Downloads | API |
| :--- | :--- | :---: | :---: | :---: |
| [`viso-math`](https://crates.io/crates/viso-math) | Allocation-free vectors, matrices, quaternions, transforms and geometry. | [![Version](https://img.shields.io/crates/v/viso-math?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-math) | [![Downloads](https://img.shields.io/crates/d/viso-math?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-math) | [Docs](https://docs.rs/viso-math/latest/) |
| [`viso-ende`](https://crates.io/crates/viso-ende) | Bounded binary encoding and decoding, derived codecs and JSON interchange. | [![Version](https://img.shields.io/crates/v/viso-ende?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-ende) | [![Downloads](https://img.shields.io/crates/d/viso-ende?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-ende) | [Docs](https://docs.rs/viso-ende/latest/) |
| [`viso-handle`](https://crates.io/crates/viso-handle) | Shared native window handles and external image descriptions for platform and GPU layers. | [![Version](https://img.shields.io/crates/v/viso-handle?style=flat-square&label=version&color=0F766E)](https://crates.io/crates/viso-handle) | [![Downloads](https://img.shields.io/crates/d/viso-handle?style=flat-square&label=downloads&color=64748B)](https://crates.io/crates/viso-handle) | [Docs](https://docs.rs/viso-handle/latest/) |

### Native extensions: Viso Ext

Need Bluetooth LE, WebRTC, LiveKit, networking, secure storage, device services or other OS integrations? Explore [**Viso Ext**](https://github.com/visoui/viso-ext), the companion extension ecosystem. Its crates are maintained separately and are not duplicated in this directory.

[![Viso Ext](https://img.shields.io/badge/Explore-Viso%20Ext-0F766E?style=flat-square&logo=github)](https://github.com/visoui/viso-ext)

## Build with us

Viso is at an early stage of its journey. APIs and tooling may evolve as the project develops, and feedback from people building with Viso is especially valuable.

Whether you are exploring the framework, creating something with it, improving documentation, or contributing to the runtime, there is a place for you in the project.

- **Try Viso** and tell us what works well and what could be better.
- **Share what you build** and inspire other developers.
- **[Report an issue](https://github.com/visoui/viso/issues)** or propose an improvement.
- **[Open a pull request](https://github.com/visoui/viso/pulls)** and help shape the ecosystem.

## License

Viso is available under your choice of the [MIT License](https://opensource.org/license/mit) or the [Apache License, Version 2.0](https://www.apache.org/licenses/LICENSE-2.0).

---

<div align="center">

### The next great experience starts with an idea.

If Viso inspires yours, consider giving the project a star.<br>
It helps more developers discover Viso and supports the growth of the community.

[![Star Viso on GitHub](https://img.shields.io/badge/Star%20Viso%20on%20GitHub-18181B?style=for-the-badge&logo=github&logoColor=white)](https://github.com/visoui/viso)

[viso.im](https://viso.im) · [GitHub](https://github.com/visoui/viso) · [crates.io](https://crates.io/crates/viso)

</div>
