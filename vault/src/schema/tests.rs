use super::*;

#[test]
fn test_note_type_roundtrip() {
    for t in NoteType::all() {
        let s = t.as_str();
        let parsed: NoteType = s.parse().expect("should parse");
        assert_eq!(*t, parsed);
    }
}

#[test]
fn test_note_type_serde_roundtrip() {
    for t in NoteType::all() {
        let json = serde_json::to_string(t).expect("serialize");
        let parsed: NoteType = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(*t, parsed);
    }
}

#[test]
fn test_origin_roundtrip() {
    for o in Origin::all() {
        let s = o.as_str();
        let parsed: Origin = s.parse().expect("should parse");
        assert_eq!(*o, parsed);
    }
}

#[test]
fn test_status_roundtrip() {
    for s in Status::all() {
        let str_val = s.as_str();
        let parsed: Status = str_val.parse().expect("should parse");
        assert_eq!(*s, parsed);
    }
}

#[test]
fn test_method_roundtrip() {
    for m in Method::all() {
        let s = m.as_str();
        let parsed: Method = s.parse().expect("should parse");
        assert_eq!(*m, parsed);
    }
}

#[test]
fn test_method_includes_manual() {
    assert!(Method::all().contains(&Method::Manual));
}

#[test]
fn test_unknown_note_type_errors() {
    assert!("blogpost".parse::<NoteType>().is_err());
}

#[test]
fn test_note_type_digest_review_variants() {
    assert_eq!("digest".parse::<NoteType>(), Ok(NoteType::Digest));
    assert_eq!("review".parse::<NoteType>(), Ok(NoteType::Review));
    assert_eq!(NoteType::Digest.as_str(), "digest");
    assert_eq!(NoteType::Review.as_str(), "review");
    assert!(NoteType::all().contains(&NoteType::Digest));
    assert!(NoteType::all().contains(&NoteType::Review));
}

#[test]
fn test_note_type_session_variant() {
    assert_eq!("session".parse::<NoteType>(), Ok(NoteType::Session));
    assert_eq!(NoteType::Session.as_str(), "session");
    assert!(NoteType::all().contains(&NoteType::Session));
}

#[test]
fn test_note_type_reminders_variant() {
    assert_eq!("reminders".parse::<NoteType>(), Ok(NoteType::Reminders));
    assert_eq!(NoteType::Reminders.as_str(), "reminders");
    assert!(NoteType::all().contains(&NoteType::Reminders));
}

#[test]
fn test_method_includes_harvest() {
    assert_eq!("harvest".parse::<Method>(), Ok(Method::Harvest));
    assert_eq!(Method::Harvest.as_str(), "harvest");
    assert!(Method::all().contains(&Method::Harvest));
}

#[test]
fn validate_repo_slug_accepts_org_repo_and_rejects_malformed() {
    // Well-formed <org>/<repo> passes; everything else fails and the caller
    // skips the repo hub edge (but still publishes the note).
    assert!(validate_repo_slug("tatari-tv/slack-cli"));
    assert!(validate_repo_slug("scottidler/loopr"));
    assert!(!validate_repo_slug(""), "empty");
    assert!(!validate_repo_slug("loopr"), "no slash");
    assert!(!validate_repo_slug("a/b/c"), "more than one slash");
    assert!(!validate_repo_slug("a/"), "empty repo component");
    assert!(!validate_repo_slug("/b"), "empty org component");
}

/// Every variant of every schema enum carries a non-empty, non-duplicated
/// description. The `match` arms are exhaustive, so a new variant fails to
/// compile without one; this guards the softer failure of an empty or
/// copy-pasted string.
#[test]
fn every_schema_variant_has_a_distinct_description() {
    fn check<T: std::fmt::Debug>(kind: &str, items: &[T], describe: impl Fn(&T) -> &'static str) {
        let mut seen: Vec<&'static str> = Vec::new();
        for item in items {
            let desc = describe(item);
            assert!(
                !desc.trim().is_empty(),
                "{kind} variant {item:?} has an empty description"
            );
            assert!(
                !seen.contains(&desc),
                "{kind} variant {item:?} reuses another variant's description: {desc}"
            );
            seen.push(desc);
        }
    }
    check("NoteType", NoteType::all(), NoteType::description);
    check("Origin", Origin::all(), Origin::description);
    check("Status", Status::all(), Status::description);
    check("Method", Method::all(), Method::description);
}

/// The `Entity` hub contract is stated in the description that ships to the
/// vault doc and to oracle's `schema_info`; cortex.yml's `entities/**`
/// path-exempt is the enforcing half of the same rule.
#[test]
fn entity_description_states_the_hub_contract() {
    let desc = NoteType::Entity.description();
    assert!(
        desc.contains("carries no `origin` or `status`"),
        "Entity description must state the hub contract, got: {desc}"
    );
}

#[test]
fn transcript_from_staging_covers_social_and_reddit() {
    for t in [
        NoteType::Youtube,
        NoteType::Video,
        NoteType::Article,
        NoteType::Social,
        NoteType::Reddit,
    ] {
        assert!(t.transcript_from_staging(), "{t} reads its transcript from staging");
        assert!(
            NoteType::transcript_eligible().contains(&t),
            "{t} must stay transcript-eligible"
        );
    }
    for t in [
        NoteType::Image,
        NoteType::Audio,
        NoteType::Note,
        NoteType::Vocab,
        NoteType::Github,
    ] {
        assert!(
            !t.transcript_from_staging(),
            "{t} keeps its in-note transcript or has none"
        );
    }
}
