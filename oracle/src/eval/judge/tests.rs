use super::*;

#[test]
fn mock_judge_returns_default_for_unknown_pairs() {
    let j = MockJudge::new(1);
    assert_eq!(j.judge("q", "Some Note", "body").expect("judge"), 1);
}

#[test]
fn mock_judge_returns_override_for_known_pair() {
    let j = MockJudge::new(0).with("claude code", "Claude", 3);
    assert_eq!(j.judge("claude code", "Claude", "body").expect("judge"), 3);
    // a different query/title pair falls back to default
    assert_eq!(j.judge("other", "Claude", "body").expect("judge"), 0);
}

#[test]
fn mock_judge_clamps_scores_to_max() {
    let j = MockJudge::new(9).with("q", "T", 8);
    assert_eq!(j.judge("q", "T", "").expect("judge"), MAX_SCORE);
    assert_eq!(j.judge("nope", "X", "").expect("judge"), MAX_SCORE);
}

#[test]
fn parse_score_reads_bare_integer() {
    assert_eq!(parse_score("2").expect("ok"), 2);
    assert_eq!(parse_score("0\n").expect("ok"), 0);
}

/// Inverts `parse_score_reads_first_integer_amid_prose`: a refusal or a
/// comment on the note can hold any number, and it was stored as a grade.
#[test]
fn an_integer_inside_prose_is_not_a_grade() {
    for reply in [
        "This is a 2024 paper on another topic.",
        "The relevance is 2 out of 3",
        "Score: 3",
        "3/3",
        "no number here",
        "",
    ] {
        let err = parse_score(reply).expect_err(reply);
        assert!(format!("{err}").contains("not one grade"), "{err}");
    }
}

/// Inverts `parse_score_clamps_out_of_range`: 7 is not on the scale.
#[test]
fn a_number_off_the_scale_is_not_a_grade() {
    for reply in ["7", "256", "-1"] {
        assert!(parse_score(reply).is_err(), "{reply:?}");
    }
}

#[test]
fn a_grade_on_its_own_line_counts_unless_another_line_disagrees() {
    assert_eq!(parse_score("2\n\nThe note covers 40 cases.").expect("leads"), 2);
    assert_eq!(parse_score("Let me reconsider.\n\n1").expect("closes"), 1);
    assert_eq!(parse_score("1\nOn reflection:\n1").expect("agrees"), 1);
    assert!(parse_score("1\nOn reflection:\n2").is_err());
}

#[test]
fn judge_input_budget_leaves_the_full_note_budget_after_framing() {
    let note = "n".repeat(8_000);
    let input = format!("# QUERY\nq\n\n# NOTE TITLE\nt\n\n# NOTE\n{note}\n");
    let budget = judge_input_budget(&input, &note, 8_000);
    assert_eq!(budget, input.chars().count(), "a note at the cap reaches fabric whole");
    // A note over the cap is still cut by fabric.
    let long = "n".repeat(9_000);
    let input = format!("# QUERY\nq\n\n# NOTE\n{long}\n");
    assert!(judge_input_budget(&input, &long, 8_000) < input.chars().count());
}

#[test]
fn mock_judge_failing_pair_errors() {
    let j = MockJudge::new(2).failing("q", "T");
    assert!(j.judge("q", "T", "x").is_err());
    assert_eq!(j.judge("q", "U", "x").unwrap(), 2);
}
