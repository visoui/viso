//! QR encoding: a short link (version 3–4), a long link with a query
//! (version 8–10), a numeric payload, and the largest byte payload a
//! version-40 symbol holds at low correction, each with its mask search and
//! its drawing.
//!
//! Run release (`cargo bench -p viso-ui --bench qr_encode`); debug timing is
//! not a perf result.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use viso_ui::{QrCode, QrEcc, Rgba};

fn bench(c: &mut Criterion) {
    let long: String =
        "https://viso.dev/share?doc=8f3a2c9e&from=desktop&utm_source=qr&page=17#section-4"
            .repeat(2);
    let numeric = "31415926535897932384626433832795028841971693993751".repeat(4);
    let largest: String = (0..2953)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect();
    let mut group = c.benchmark_group("qr_encode");
    for (name, text, ecc) in [
        ("short_link_m", "https://viso.dev/x/42", QrEcc::Medium),
        ("long_link_q", long.as_str(), QrEcc::Quartile),
        ("numeric_h", numeric.as_str(), QrEcc::High),
        ("v40_bytes_l", largest.as_str(), QrEcc::Low),
    ] {
        group.throughput(Throughput::Bytes(text.len() as u64));
        group.bench_function(name, |b| {
            b.iter(|| QrCode::encode(black_box(text), ecc).expect("fits"))
        });
    }
    let code = QrCode::encode(&largest, QrEcc::Low).expect("fits");
    let (dark, light) = (Rgba::new(0.0, 0.0, 0.0, 1.0), Rgba::new(1.0, 1.0, 1.0, 1.0));
    group.bench_function("v40_drawing", |b| {
        b.iter(|| black_box(&code).drawing(dark, light, 4))
    });
    group.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
