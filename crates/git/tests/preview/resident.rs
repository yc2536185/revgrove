use super::{
    CancelToken, ErrorKind, Fixture, Git, PREVIEW_PREFIX, PreviewContent, PreviewFile,
    PreviewSource,
};
use revgrove_git::{PagedFile, PreviewStorage};
use std::{fs::File, io::Write, time::Instant};

fn source(f: &Fixture, kind: PreviewSource, size: u64, first: Vec<u8>, oid: &str) -> PagedFile {
    let token = CancelToken::new();
    let repo = Git::default().open(&f.0, &token).unwrap();
    repo.paged_file(
        PreviewFile {
            source: kind,
            path: "probe.bin".into(),
            oid: Some(oid.into()),
            mode: Some("100644".into()),
            size,
            content: PreviewContent::Prefix(first),
        },
        &token,
    )
    .unwrap()
}

#[test]
fn paged_partial_object_search_matches_full_stream_at_prefix_and_page_seams() {
    let f = Fixture::new();
    let token = CancelToken::new();
    let mut data = vec![0; 2 * 1024 * 1024];
    let le = [0x2d, 0x4e, 0x87, 0x65];
    let be = [0x4e, 0x2d, 0x65, 0x87];
    let boundary = PREVIEW_PREFIX;
    let page = 32768;
    for at in [9, 16, page - 2, boundary - 2, boundary + 31, boundary + 80] {
        data[at..at + 4].copy_from_slice(&le);
    }
    for at in [21, 32, page + 12, boundary + 12] {
        data[at..at + 4].copy_from_slice(&be);
    }
    f.save("probe.bin", &data);
    let oid = f.git(&["hash-object", "-w", "--no-filters", "--", "probe.bin"]);
    let size = data.len() as u64;
    let prefix = data[..boundary].to_vec();
    let file = source(&f, PreviewSource::Index, size, prefix.clone(), &oid);
    let aligned = |pattern: &[u8], cursor: usize, backward| {
        file.find_utf16(pattern, 0..size, cursor as u64, backward, &token)
            .unwrap()
            .map(|hit| hit.start as usize)
    };
    assert_eq!(aligned(&le, 0, false), Some(16));
    assert_eq!(aligned(&be, 0, false), Some(32));
    assert_eq!(aligned(&le, page, true), Some(page - 2));
    assert_eq!(aligned(&be, page + 13, true), Some(page + 12));
    // The nearest start could straddle the end of the prefix. An earlier
    // resident match must never win just because it fits in the cache.
    assert_eq!(aligned(&le, boundary, true), Some(boundary - 2));
    assert_eq!(aligned(&le, page + 1, false), Some(boundary - 2));
    assert_eq!(aligned(&le, boundary + 32, false), Some(boundary + 80));
    assert_eq!(aligned(&le, 0, true), Some(boundary + 80));
    assert_eq!(aligned(&le, boundary + 81, false), Some(16));
    assert_eq!(aligned(b"absent", 1, true), None);
    assert_eq!(
        file.find(&le, 0..size, 0, false, &token).unwrap(),
        Some(9..13)
    );
    assert_eq!(file.storage(), PreviewStorage::Prefix);
    // No object with this ID exists. A successful prefix hit proves that the
    // fast path answered without launching Git or replacing the window.
    let missing = source(&f, PreviewSource::Index, size, prefix, &"1".repeat(40));
    assert_eq!(
        missing.find(&be, 0..size, 40, true, &token).unwrap(),
        Some(32..36)
    );
    assert_eq!(
        missing.find_utf16(&le, 0..size, 0, false, &token).unwrap(),
        Some(16..20)
    );
    assert!(missing.find(b"absent", 0..size, 0, false, &token).is_err());
    token.cancel();
    assert_eq!(
        missing
            .find(&be, 0..size, 40, true, &token)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
}

#[test]
#[ignore = "Manual Release measurement. Creates a 160 MiB local fixture and a bounded temporary cache."]
fn measure_paged_object_tail_and_cached_reverse() {
    let f = Fixture::new();
    const MIB: usize = 1024 * 1024;
    let mut out = File::create_new(f.0.join("probe.bin")).unwrap();
    let mut block = vec![0; MIB];
    for _ in 0..159 {
        out.write_all(&block).unwrap();
    }
    block[MIB - 6..].copy_from_slice(b"needle");
    out.write_all(&block).unwrap();
    drop(out);
    f.git(&["add", "--", "probe.bin"]);
    let oid = f.git(&["rev-parse", ":probe.bin"]);
    let size = 160 * MIB as u64;
    let cancel = CancelToken::new();
    for kind in [PreviewSource::Index, PreviewSource::WorkingTree] {
        let file = source(&f, kind.clone(), size, vec![0; PREVIEW_PREFIX], &oid);
        let read = |at| {
            let start = Instant::now();
            assert_eq!(file.read(at..at + 32768, &cancel).unwrap().len(), 32768);
            start.elapsed().as_micros()
        };
        let pages = [0, 32768, 65536, 98304, size - 32768, size - 32768].map(read);
        let mut reverse = [0; 11];
        for sample in &mut reverse {
            let start = Instant::now();
            assert_eq!(
                file.find(b"needle", 0..size, size, true, &cancel).unwrap(),
                Some(size - 6..size)
            );
            *sample = start.elapsed().as_nanos();
        }
        reverse.sort_unstable();
        eprintln!(
            "source={kind:?} storage={:?} pages_us={pages:?} reverse_median_ns={} min={} max={}",
            file.storage(),
            reverse[5],
            reverse[0],
            reverse[10]
        );
        assert_eq!(
            file.find(b"needle", 0..size, 0, true, &cancel).unwrap(),
            Some(size - 6..size)
        );
        assert_eq!(
            file.find(b"needle", 0..size, size - 8, false, &cancel)
                .unwrap(),
            Some(size - 6..size)
        );
    }
}
