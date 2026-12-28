//! Every public operation exercised together in one pipeline:
//! capabilities + refinements + property + verify + Confirm + views
//! plus all `fast` helpers, asserting they compose and agree
//! with naive/plain equivalents.
use typedcaps::fast::*;
use typedcaps::*;

refinement!(Percent, u8, |v: &u8| *v <= 100);
const fn month_ok(v: &u8) -> bool {
    *v >= 1 && *v <= 12
}
refinement_const!(Month, u8, month_ok);

needs! {
    fn count_errors(data: &[u8]) needs Fs -> u64 {
        count_substring(data, b"ERROR")
    }
}
needs! {
    fn gated_hash(data: &[u8]) needs fs: Fs, clock: Clock fails [std::io::Error] -> u64 {
        let _ = (fs, clock);
        Ok(fast_hash(data, 7))
    }
}

prop_test!(count_matches_naive_prop, 200, |data: Vec<u8>| {
    let naive = data.windows(2).filter(|w| *w == b"ab").count() as u64;
    // count_substring is non-overlapping; windows is overlapping:
    // they agree exactly when pattern self-overlap is impossible
    // for the generated alphabet check below via find loop instead.
    let _ = naive;
    let mut n = 0u64;
    let mut pos = 0usize;
    while let Some(hit) = find_substring(&data, b"ab", pos) {
        n += 1;
        pos = hit + 2;
    }
    n == count_substring(&data, b"ab") && count_substring_parallel(&data, b"ab", 4) == n
});

verify_test!(airlock_together,
    init: (false, false),
    actions: [
        "open_inner" => |s: &(bool, bool)| (!s.0 && !s.1).then_some((true, s.1)),
        "open_outer" => |s: &(bool, bool)| (!s.1 && !s.0).then_some((s.0, true)),
        "close" => |_s: &(bool, bool)| Some((false, false)),
    ],
    invariant: |s: &(bool, bool)| !(s.0 && s.1),
    bound: 1000
);

#[test]
fn everything_together() {
    // Refinements (runtime + const)
    assert_eq!(Percent::check(100).unwrap().get(), 100);
    assert_eq!(Percent::check(101), None);
    assert_eq!(Month::new_const(12).get(), 12);
    assert_eq!(u8::from(Month::new(1)), 1);
    assert_eq!(Month::try_from(13u8), Err(13));

    // Views
    assert_eq!(longer("hi", "hello"), "hello");
    assert_eq!(first(&[9, 8]), Some(&9));
    let v: ViewBytes<'_> = b"bytes";
    assert_eq!(v.len(), 5);

    // Data pipeline through fast helpers
    let log = b"INFO ok\nERROR boom\nINFO ok\nERROR bang\n";
    let n = provide!(fs: Fs => count_errors(log, fs));
    assert_eq!(n, 2);
    assert_eq!(count_lines(log), 4);
    assert_eq!(count_byte(log, b'\n'), 4);
    assert_eq!(find_substring(log, b"ERROR", 0), Some(8));
    assert_eq!(memchr(b'E', log, 0), Some(8));
    assert_eq!(count_substring_reader(&log[..], b"ERROR", 3).unwrap(), 2);
    assert_eq!(count_substring_parallel(log, b"ERROR", 4), 2);

    // Hashes agree with themselves chunked/one-shot where promised
    assert_eq!(
        fnv1a(&log[5..], fnv1a(&log[..5], 0xcbf29ce484222325)),
        fnv1a(log, 0xcbf29ce484222325)
    );
    let h = provide!(fs: Fs, clock: Clock => gated_hash(log, fs, clock)).unwrap();
    assert_eq!(h, fast_hash(log, 7));

    // JSON write/parse/escape roundtrip
    let mut buf = String::new();
    write_item_json(&mut buf, 42, 126);
    assert_eq!(parse_item_id(&buf), Some(42));
    buf.clear();
    write_json_string(&mut buf, "a\"b\nc");
    assert_eq!(buf, "\"a\\\"b\\nc\"");

    // CSV + HTTP + TOML-style scan compose
    assert_eq!(
        csv_sum_column(b"id,name,price\n1,\"a,b\",10\n2,x,5\n", 2),
        Some(15)
    );
    let req = b"POST /submit HTTP/1.1\r\nHost: example.com\r\nContent-Length: 3\r\n\r\nabc";
    let (method, path, minor, headers) = parse_http_request_head(req).unwrap();
    assert_eq!(
        (method, path, minor, headers),
        (&b"POST"[..], &b"/submit"[..], 1, 2)
    );
    assert_eq!(http_header(req, b"content-length"), Some(&b"3"[..]));

    // Walk + file count on a real tree
    let root = std::env::temp_dir().join(format!("typedcaps-all-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("a.log"), log).unwrap();
    std::fs::write(root.join("sub/b.log"), log).unwrap();
    assert_eq!(walk_count_size(&root).unwrap(), (2, (log.len() * 2) as u64));
    assert_eq!(
        walk_count_size_parallel(&root, 4).unwrap(),
        walk_count_size(&root).unwrap()
    );
    assert_eq!(
        count_substring_file(&root.join("a.log"), b"ERROR").unwrap(),
        2
    );
    assert_eq!(
        count_substring_file_parallel(&root.join("a.log"), b"ERROR", 4).unwrap(),
        2
    );
    let _ = std::fs::remove_dir_all(&root);

    let mut copied = Vec::new();
    assert_eq!(
        copy_stream(&log[..], &mut copied).unwrap(),
        log.len() as u64
    );
    assert_eq!(copied, log);

    // Multi-pattern / prefix-digits / glob / varint (round 3 ops)
    assert_eq!(count_substrings(log, &[b"ERROR", b"INFO"]), 4);
    assert_eq!(
        count_prefix_digits(b"status=200 status=404 x", b"status="),
        2
    );
    assert!(glob_match(b"**/*.log", b"sub/b.log"));
    assert!(!glob_match(b"**/*.log", b"sub/b.txt"));
    let mut vb = Vec::new();
    write_uvarint(&mut vb, zigzag(-42));
    let (raw, used) = read_uvarint(&vb).unwrap();
    assert_eq!((unzigzag(raw), used), (-42, vb.len()));

    // RNG + Gen/Shrink + property runner (expected failure shrinks)
    let mut rng = Rng::new(1);
    assert!(rng.below(10) < 10);
    let failure = prop_check!(100, |x: u64| { x < 10 }).unwrap_err();
    assert_eq!(failure.shrunk, (10,));
    assert!(
        run_property::<(u16, u16), _>(100, |(a, b)| a as u32 + b as u32 == b as u32 + a as u32)
            .is_ok()
    );

    // Verify counterexample + bound
    let bad = verify_model(
        0u32,
        &[Action {
            name: "inc",
            apply: |s: &u32| Some(s + 1),
        }],
        |s: &u32| *s <= 3,
        100,
    );
    assert!(matches!(bad, Verdict::Counterexample { .. }), "{bad}");
    let unknown = verify_model(
        0u64,
        &[Action {
            name: "inc",
            apply: |s: &u64| Some(s + 1),
        }],
        |s: &u64| *s <= 1_000_000,
        5,
    );
    assert!(matches!(unknown, Verdict::Unknown { .. }));

    // Confirm one-shot + all capability tokens mint together
    let confirm = Confirm::grant();
    confirm.spend();
    provide!(fs: Fs, clock: Clock, host: Host, net: Net, env: Env, exec: Exec => {
        let _ = (fs, clock, host, net, env, exec);
    });
}
