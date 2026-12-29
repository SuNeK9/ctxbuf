use ctxbuf::parsers::parse_log_text;
use ctxbuf::tee_filter::{TEE_PASS_THROUGH_BYTES, mask_command_output_with_exit};

// These inputs contain no real diagnostics. A collapse count, a fake FAIL
// counter or the index footer alone must never count as evidence of failure.
#[track_caller]
fn assert_unparsed(profile: &str, raw: &str, code: i32) {
    let report = parse_log_text(raw, Some(code));
    assert!(report.diagnostics.is_empty());
    assert!(report.unparsed_failure, "exit {code}");

    let lines: Vec<_> = raw
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(i, line)| (i as u64 + 1, line))
        .collect();
    // Empty or whitespace-only stdout has no lines to preserve.
    let expected = lines.iter().rev().take(8).copied();
    let tail = report
        .tail
        .iter()
        .rev()
        .map(|(n, line)| (*n, line.as_str()));
    assert!(tail.eq(expected), "incorrect parser tail for exit {code}");

    let masked = mask_command_output_with_exit(profile, raw, "run.log", Some(code));
    let marker = format!("[ctxbuf tee-filter: UNPARSED FAILURE (exit {code})");
    assert!(masked.starts_with(&marker), "{profile}, exit {code}");
    if raw.len() <= TEE_PASS_THROUGH_BYTES {
        assert!(
            masked.ends_with(raw),
            "short output changed for exit {code}"
        );
    } else {
        // The filter appends LF. A preceding literal CR is part of the payload.
        let mut body = masked.rsplit_terminator('\n');
        assert!(body.next().unwrap().starts_with("[ctxbuf tee-filter: raw "));
        for &(_, line) in lines.iter().rev().take(25) {
            assert!(
                body.next() == Some(line),
                "{profile} lost tail for exit {code}"
            );
        }
    }
}

#[test]
fn silent_failures_still_report_the_exit_code() {
    for code in [i32::MIN, -1, 1, 137, i32::MAX] {
        assert_unparsed("auto", "", code);
        assert_unparsed("auto", " \r\n\t\n", code);
        assert_unparsed("auto", &" \r\n".repeat(1500), code);
    }
}

#[test]
fn zero_counts_cannot_hide_a_crash() {
    for profile in ["auto", "jest", "playwright"] {
        for padding in [0, TEE_PASS_THROUGH_BYTES] {
            let raw = format!(
                "PASS (0) FAIL (0)\r\n{}\r\n  \x1b[31mrunner stopped\x1b[0m \t\r\n\r\n",
                ".".repeat(padding)
            );
            assert_unparsed(profile, &raw, 139);
        }
    }
}

#[test]
fn counters_cannot_push_a_real_diagnostic_past_the_display_limit() {
    let error = "error: runner stopped";
    let raw = format!("{}{error}", "PASS (0) FAIL (0)\r\n".repeat(250));
    let masked = mask_command_output_with_exit("auto", &raw, "run.log", Some(1));
    assert!(masked.lines().any(|line| line == error));
}

#[test]
fn successful_and_unknown_exits_keep_short_output_unchanged() {
    for exit in [None, Some(0)] {
        for raw in ["", "PASS (0) FAIL (0)\r\n"] {
            assert!(!parse_log_text(raw, exit).unparsed_failure);
            assert_eq!(
                mask_command_output_with_exit("auto", raw, "run.log", exit),
                raw
            );
        }
    }
}

#[test]
fn multibyte_single_line_crosses_sampling_and_masking_boundaries() {
    for bytes in [
        TEE_PASS_THROUGH_BYTES - 1,
        TEE_PASS_THROUGH_BYTES,
        TEE_PASS_THROUGH_BYTES + 1,
    ] {
        let raw = format!("{}🦀", "x".repeat(bytes - 4));
        assert_unparsed("auto", &raw, -9);
    }
    assert_unparsed("auto", &format!("x{}", "🦀界".repeat(150_000)), 2);
}

#[test]
fn randomized_utf8_logs_never_lose_failures() {
    // Fixed-seed xorshift32 keeps failures reproducible without a fuzz runner.
    let mut seed = 0xc7b0_f030_u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let profiles = [
        "auto",
        "cargo",
        "pytest",
        "tsc",
        "eslint",
        "jest",
        "playwright",
        "mypy",
        "go",
        "git-diff",
    ];
    for _ in 0..256 {
        let code = next() as i32;
        let profile = profiles[next() as usize % profiles.len()];
        let mut raw = String::new();
        for _ in 0..next() % 3000 {
            match next() % 16 {
                0 => raw.push_str("\r\n"),
                1 => raw.push_str("\x1b[32mPASS (0) FAIL (0)\x1b[0m\n"),
                2 => raw.push_str("\0\t "),
                3 => raw.push((next() % 128) as u8 as char),
                _ => raw
                    .push(char::from_u32(next() % 0x110000).unwrap_or(char::REPLACEMENT_CHARACTER)),
            }
        }
        assert_unparsed(profile, &raw, code);

        // Also exercise the diagnostic branch with the same noisy prefix.
        let error = "error[E0308]: mismatched types";
        raw.push_str("\r\n");
        raw.push_str(error);
        let report = parse_log_text(&raw, Some(code));
        assert!(!report.unparsed_failure);
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("E0308"))
        );
        let masked = mask_command_output_with_exit("cargo", &raw, "run.log", Some(code));
        assert!(masked.lines().any(|line| line == error));
        assert!(!masked.starts_with("[ctxbuf tee-filter: UNPARSED FAILURE"));
    }
}
