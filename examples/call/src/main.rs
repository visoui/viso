//! Call, run: see the library for what it does.

fn main() {
    // The cameras' pictures, for the preview and the call.
    #[cfg(feature = "video")]
    viso_camera::install();
    viso::run::<viso_example_call::CallApp>();
}
