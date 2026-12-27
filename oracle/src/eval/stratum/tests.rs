use super::*;

fn scores(n: usize) -> Vec<PairedScore> {
    (0..n)
        .map(|i| PairedScore {
            ndcg_a: 0.5,
            ndcg_b: if i % 2 == 0 { 0.7 } else { 0.8 },
        })
        .collect()
}

#[test]
fn floor_overrides_the_verdict_and_nothing_else() {
    let n = STRATUM_MIN_N - 1;
    let under = summarize(
        "session",
        "configured",
        Split::Confirm,
        &scores(n),
        vec![],
        vec![],
        None,
    )
    .row;
    let plain = paired::summarize("configured", Split::Confirm, &scores(n), vec![], vec![], None);
    assert_eq!((plain.verdict, under.verdict), (Verdict::Ship, Verdict::Insufficient));
    assert_eq!(
        PairedRow {
            verdict: plain.verdict,
            ..under
        },
        plain
    );
}

/// At the floor the ordinary rule decides, so a flat stratum still holds.
#[test]
fn at_the_floor_the_ordinary_rule_decides() {
    let at = |s: &[PairedScore], budget| {
        summarize("session", "t", Split::Confirm, s, vec![], vec![9.0], budget)
            .row
            .verdict
    };
    let up = scores(STRATUM_MIN_N);
    assert_eq!(at(&up, None), Verdict::Ship);
    assert_eq!(at(&up, Some(5)), Verdict::Hold, "over the latency budget");
    let down: Vec<PairedScore> = up
        .iter()
        .map(|s| PairedScore {
            ndcg_a: s.ndcg_b,
            ndcg_b: s.ndcg_a,
        })
        .collect();
    assert_eq!(at(&down, None), Verdict::Hold);
}

#[test]
fn paired_shares_use_the_pair_pool() {
    let list = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let (a, b) = (list(&["x", "s"]), list(&["s", "gone"]));
    // `other` is relevant but in neither list, so it must not raise the IDCG.
    let j: Judgments = [("x", 1), ("s", 3), ("gone", 2), ("other", 3)]
        .map(|(p, s)| (p.to_string(), s))
        .into();
    let bucket = |p: &str| match p {
        "s" => "session",
        "gone" => NOT_IN_INDEX,
        _ => "article",
    };
    let (sa, sb) = paired_shares(&a, &b, &j, 10, bucket).expect("relevant pool");
    let score = paired::paired_ndcg(&a, &b, &j, 10).expect("relevant pool");
    assert!((sa.values().sum::<f64>() - score.ndcg_a).abs() < 1e-9);
    assert!((sb.values().sum::<f64>() - score.ndcg_b).abs() < 1e-9);
    assert!(sb[NOT_IN_INDEX] > 0.0, "a path out of the index keeps its gain");
    assert_eq!(paired_shares(&a, &b, &Judgments::new(), 10, bucket), None);
}

#[test]
fn render_shares_dashes_a_type_the_row_never_surfaced() {
    let one = TypeShares::from([("session".to_string(), 0.25)]);
    let two = TypeShares::from([(NOT_IN_INDEX.to_string(), 0.5)]);
    let out = render_shares("mode", &[("one".to_string(), &one), ("two".to_string(), &two)]);
    let cells: Vec<Vec<&str>> = out.lines().map(|l| l.split_whitespace().collect()).collect();
    assert_eq!(cells[0], ["mode", "all", NOT_IN_INDEX, "session"]);
    assert_eq!(cells[1], ["one", "0.2500", "-", "0.2500"]);
    assert_eq!(cells[2], ["two", "0.5000", "0.5000", "-"]);
}
