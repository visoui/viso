//! The files the browser hands the installed app to open (the File
//! Handling API): each arrives through the page's `launchQueue` as a file
//! handle, delivered under a path of its own, which a read reads and a save
//! writes in place once the user lets the page.

use std::path::{Path, PathBuf};

use js_sys::{Array, Function, Promise, Reflect, Uint8Array};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::{Closure, JsValue};
use wasm_bindgen_futures::{JsFuture, spawn_local};

use super::{LOOP, dom_window, drive, push};
use crate::DocumentDone;
use crate::event::RawEvent;

/// Hear the files the browser hands the app, from now on: those that
/// launched it, then each opened while it runs.
pub(super) fn listen() {
    let Ok(queue) = Reflect::get(&dom_window(), &"launchQueue".into()) else {
        return;
    };
    let Ok(consume) = Reflect::get(&queue, &"setConsumer".into()) else {
        return;
    };
    let Ok(consume) = consume.dyn_into::<Function>() else {
        return;
    };
    let consumer = Closure::<dyn FnMut(JsValue)>::new(|params: JsValue| {
        let files = Reflect::get(&params, &"files".into())
            .ok()
            .and_then(|files| files.dyn_into::<Array>().ok());
        let paths: Vec<PathBuf> = files
            .iter()
            .flat_map(Array::iter)
            .map(|handle| {
                let name = Reflect::get(&handle, &"name".into())
                    .ok()
                    .and_then(|n| n.as_string())
                    .unwrap_or_default();
                LOOP.with(|l| {
                    let mut handles = l.documents.borrow_mut();
                    // A folder of its own, so two files of one name differ.
                    let path = PathBuf::from(format!("/opened/{}/{name}", handles.len() + 1));
                    handles.push((path.clone(), handle));
                    path
                })
            })
            .collect();
        if !paths.is_empty() {
            push(RawEvent::OpenFiles { paths });
            drive();
        }
    });
    let _ = consume.call1(&queue, consumer.as_ref());
    // The queue keeps calling it for the page's life.
    consumer.forget();
}

/// The handle delivered as `path`.
fn handle(path: &Path) -> Result<JsValue, String> {
    LOOP.with(|l| {
        let handles = l.documents.borrow();
        let found = handles.iter().find(|(held, _)| held == path);
        found.map(|(_, handle)| handle.clone())
    })
    .ok_or_else(|| {
        format!(
            "`{}` is no file the browser handed the page",
            path.display()
        )
    })
}

/// The promise `object.name(args…)` answers with, awaited.
async fn call(object: &JsValue, name: &str, args: &Array) -> Result<JsValue, String> {
    let method = Reflect::get(object, &name.into())
        .and_then(|m| m.dyn_into::<Function>())
        .map_err(|_| format!("the browser has no `{name}`"))?;
    let promise = method
        .apply(object, args)
        .and_then(|p| p.dyn_into::<Promise>())
        .map_err(describe)?;
    JsFuture::from(promise).await.map_err(describe)
}

/// What a rejection says.
fn describe(error: JsValue) -> String {
    Reflect::get(&error, &"message".into())
        .ok()
        .and_then(|m| m.as_string())
        .or_else(|| error.as_string())
        .unwrap_or_else(|| "the browser refused".to_owned())
}

/// Read the file delivered as `path`.
pub(super) fn read(path: PathBuf, done: DocumentDone<Vec<u8>>) {
    let handle = match handle(&path) {
        Ok(handle) => handle,
        Err(why) => return done(Err(why)),
    };
    spawn_local(async move {
        let read = async {
            let file = call(&handle, "getFile", &Array::new()).await?;
            let buffer = call(&file, "arrayBuffer", &Array::new()).await?;
            Ok(Uint8Array::new(&buffer).to_vec())
        };
        done(read.await);
    });
}

/// Write `bytes` over the file delivered as `path`; the browser asks the
/// user first, once.
pub(super) fn save(path: PathBuf, bytes: Vec<u8>, done: DocumentDone<()>) {
    let handle = match handle(&path) {
        Ok(handle) => handle,
        Err(why) => return done(Err(why)),
    };
    spawn_local(async move {
        let saved = async {
            let writable = call(&handle, "createWritable", &Array::new()).await?;
            let data = Array::of1(&Uint8Array::from(bytes.as_slice()));
            call(&writable, "write", &data).await?;
            call(&writable, "close", &Array::new()).await?;
            Ok(())
        };
        done(saved.await);
    });
}
