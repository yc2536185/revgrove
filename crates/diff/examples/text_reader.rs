//! Reproducible, in-memory Release timings for the Diff reader. No Git or UI.
use revgrove_diff::{
    DiffDocument, DiffEncoding, SearchIndex, SearchOptions, Side, TextMetrics, TextPoint,
    TextSelection, ViewRows,
};
use std::{fmt::Write as _, hint::black_box, time::Instant};

fn run<T>(name: &str, mut f: impl FnMut() -> T) {
    black_box(f());
    let mut times = [0.0; 7];
    for elapsed in &mut times {
        let start = Instant::now();
        black_box(f());
        *elapsed = start.elapsed().as_secs_f64() * 1000.;
    }
    times.sort_by(f64::total_cmp);
    println!(
        "{name:<32} median_ms={:.4} min_ms={:.4} max_ms={:.4}",
        times[3], times[0], times[6]
    );
}

fn long_line(encoding: DiffEncoding) {
    let fragment = "测量通道\tADC_8 位置 整词 ADC 中文";
    let text = fragment.repeat(20000);
    let source = format!("@@ -1 +1 @@\n-旧值\n+{text}\n");
    let bytes = match encoding {
        DiffEncoding::Gb18030 => encoding_rs::GB18030.encode(&source).0.into_owned(),
        _ => source.into_bytes(),
    };
    let doc = DiffDocument::parse(bytes);
    let metrics = TextMetrics::build(&doc, encoding, || false).unwrap();
    let rows = ViewRows::build(&doc, &metrics, false, Some(46), None, || false).unwrap();
    let hits =
        SearchIndex::build_measured(&doc, &metrics, "整词", SearchOptions::default(), || false)
            .unwrap();
    assert_eq!(hits.len(), 20000);
    let tail = hits.get(&doc, hits.len() - 1).unwrap();
    assert_eq!(&text[tail.range.clone()], "整词");
    let pos = TextPoint {
        index: tail.index,
        byte: tail.range.start,
    };
    assert!(rows.locate(&doc, pos).unwrap() > 5000);
    let sel = TextSelection {
        side: Side::Right,
        anchor: pos,
        head: TextPoint {
            index: pos.index,
            byte: tail.range.end,
        },
    };
    assert_eq!(
        doc.selected_text(encoding, sel, |_| true).as_deref(),
        Some("整词")
    );
    println!(
        "long={encoding:?} input_bytes={} visual_rows={}",
        doc.raw().len(),
        rows.len()
    );
    run("next_64", || {
        for i in hits.len() - 64..hits.len() {
            let hit = hits.get_measured(&doc, &metrics, i).unwrap();
            let line = metrics.line(&doc, hit.index).unwrap();
            let col = metrics
                .column(hit.index, &line.text, hit.range.start)
                .unwrap();
            black_box((
                col,
                rows.locate(
                    &doc,
                    TextPoint {
                        index: hit.index,
                        byte: hit.range.start,
                    },
                ),
            ));
        }
    });
    run("copy_hit_64", || {
        for _ in 0..64 {
            let line = metrics.line(&doc, tail.index).unwrap();
            black_box(line.text[tail.range.clone()].to_owned());
        }
    });
    run("wrap_46", || {
        ViewRows::build(&doc, &metrics, false, Some(46), None, || false).unwrap()
    });
}

fn main() {
    let mut source = String::from("@@ -1,50000 +1,50000 @@\n");
    for side in ["-old", "+new"] {
        for i in 0..50_000 {
            writeln!(
                &mut source,
                "{side}.channel_{i:05} = ReadADC(ADC, ADC_24, adc); // mixed identifiers"
            )
            .unwrap();
        }
    }
    let doc = DiffDocument::parse(source.into_bytes());
    assert_eq!(doc.split_len(), 50001);
    let encoding = DiffEncoding::Utf8;
    println!(
        "patch_bytes={} unified_rows={} split_rows={}",
        doc.raw().len(),
        doc.len(),
        doc.split_len()
    );
    for (needle, case, expected) in [
        ("ADC", false, 400_000),
        ("ADC", true, 300_000),
        ("sample", false, 0),
    ] {
        let opts = SearchOptions {
            case_sensitive: case,
            ..Default::default()
        };
        run(&format!("search_{needle}_case_{case}"), || {
            let index = SearchIndex::build(&doc, encoding, needle, opts, || false).unwrap();
            assert_eq!(index.len(), expected);
            index
        });
    }
    run("inline_1500_pairs", || {
        for index in 1..=1500 {
            black_box(doc.word_highlights(index, encoding));
            black_box(doc.word_highlights(index + 50000, encoding));
        }
    });
    for encoding in [DiffEncoding::Utf8, DiffEncoding::Gb18030] {
        long_line(encoding);
    }
}
