use super::*;
use crate::driver::structure::RelationStats;

fn objects() -> SchemaObjects {
    let mut o = SchemaObjects {
        tables: vec!["zz_a".into(), "zz_b".into(), "zz_events".into(), "zz_events_2024".into()],
        views: vec!["zz_mv".into(), "zz_v".into()],
        ..SchemaObjects::default()
    };
    o.materialized.insert("zz_mv".into());
    o.stats.insert("zz_a".into(), RelationStats { rows: Some(12), bytes: Some(8192) });
    o.stats.insert("zz_mv".into(), RelationStats { rows: Some(3), bytes: None });
    o.stats.insert("zz_b".into(), RelationStats { rows: None, bytes: None });
    o
}

fn ticked(entries: &[Entry]) -> Vec<&str> {
    entries.iter().filter(|e| e.ticked).map(|e| e.name.as_str()).collect()
}

#[test]
fn a_schema_or_the_tables_group_ticks_its_tables_and_lists_its_views_unticked() {
    for chosen in [Chosen::Schema, Chosen::Tables] {
        let e = preselect(chosen, &objects());
        let names: Vec<&str> = e.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["zz_a", "zz_b", "zz_events", "zz_events_2024", "zz_mv", "zz_v"], "{chosen:?}");
        assert_eq!(ticked(&e), ["zz_a", "zz_b", "zz_events", "zz_events_2024"], "{chosen:?}");
    }
}

#[test]
fn the_views_group_ticks_every_view_materialised_ones_too() {
    let e = preselect(Chosen::Views, &objects());
    assert_eq!(ticked(&e), ["zz_mv", "zz_v"]);
    let kinds: Vec<(&str, &Kind)> = e.iter().map(|e| (e.name.as_str(), &e.kind)).collect();
    assert_eq!(kinds[4..], [("zz_mv", &Kind::Materialized), ("zz_v", &Kind::View)]);
    assert!(kinds[..4].iter().all(|(_, k)| **k == Kind::Table));
}

#[test]
fn one_object_ticks_that_one_alone_and_an_unknown_one_none() {
    assert_eq!(ticked(&preselect(Chosen::Object("zz_b"), &objects())), ["zz_b"]);
    assert_eq!(ticked(&preselect(Chosen::Object("zz_v"), &objects())), ["zz_v"]);
    assert!(ticked(&preselect(Chosen::Object("zz_gone"), &objects())).is_empty());
}

#[test]
fn the_estimates_come_from_the_listing_and_none_stays_unknown() {
    let e = preselect(Chosen::Schema, &objects());
    let rows: Vec<Option<u64>> = e.iter().map(|e| e.rows).collect();
    assert_eq!(rows, [Some(12), None, None, None, Some(3), None]);
}

fn children(pairs: &[(&str, &[&str])]) -> Children {
    pairs.iter().map(|(c, p)| (c.to_string(), p.iter().map(|p| p.to_string()).collect())).collect()
}

#[test]
fn a_partition_of_a_ticked_table_is_left_out_and_said() {
    let mut e = preselect(Chosen::Schema, &objects());
    let out = untick_children(&mut e, &children(&[("zz_events_2024", &["zz_events"])]));
    assert_eq!(out, [LeftOut { name: "zz_events_2024".into(), with: "zz_events".into() }]);
    assert_eq!(ticked(&e), ["zz_a", "zz_b", "zz_events"]);
    assert_eq!(e[3].kind, Kind::PartOf("zz_events".into()));
}

#[test]
fn a_partition_ticked_alone_stays_and_is_marked() {
    let mut e = preselect(Chosen::Object("zz_events_2024"), &objects());
    let out = untick_children(&mut e, &children(&[("zz_events_2024", &["zz_events"])]));
    assert!(out.is_empty());
    assert_eq!(ticked(&e), ["zz_events_2024"]);
    assert_eq!(e[3].kind, Kind::PartOf("zz_events".into()));
}

#[test]
fn a_grandchild_goes_with_the_nearest_ticked_table_up_the_tree() {
    let o = SchemaObjects {
        tables: vec!["zz_c".into(), "zz_g".into(), "zz_p".into(), "zz_q".into()],
        ..SchemaObjects::default()
    };
    // zz_g is a partition of zz_c, itself one of zz_p; zz_q inherits from zz_p (legacy).
    let tree = children(&[("zz_c", &["zz_p"]), ("zz_g", &["zz_c", "zz_p"]), ("zz_q", &["zz_p"])]);
    let mut e = preselect(Chosen::Schema, &o);
    let out = untick_children(&mut e, &tree);
    let said: Vec<(&str, &str)> = out.iter().map(|l| (l.name.as_str(), l.with.as_str())).collect();
    // zz_c is unticked too, yet its read would have had zz_g: zz_c is the nearest ticked one.
    assert_eq!(said, [("zz_c", "zz_p"), ("zz_g", "zz_c"), ("zz_q", "zz_p")]);
    assert_eq!(ticked(&e), ["zz_p"]);
    // The parent unticked: the child ticked stays, its own child goes with it.
    let mut e = preselect(Chosen::Schema, &o);
    e[2].ticked = false;
    let out = untick_children(&mut e, &tree);
    let said: Vec<(&str, &str)> = out.iter().map(|l| (l.name.as_str(), l.with.as_str())).collect();
    assert_eq!(said, [("zz_g", "zz_c")]);
    assert_eq!(ticked(&e), ["zz_c", "zz_q"]);
}

#[test]
fn without_children_nothing_changes() {
    let mut e = preselect(Chosen::Schema, &objects());
    let before = e.clone();
    assert!(untick_children(&mut e, &Children::new()).is_empty());
    assert_eq!(e, before);
}

fn names(schema: Option<&str>, tables: &[&str]) -> Vec<(String, bool)> {
    file_names(schema, tables, "csv").into_iter().map(|f| (f.name, f.changed)).collect()
}

fn n(name: &str, changed: bool) -> (String, bool) {
    (name.to_string(), changed)
}

#[test]
fn a_plain_name_is_the_tables_own() {
    assert_eq!(names(None, &["zz_orders", "zz_한글"]), [n("zz_orders.csv", false), n("zz_한글.csv", false)]);
    assert_eq!(names(Some("zz_s"), &["zz_t"]), [n("zz_s.zz_t.csv", false)]);
}

#[test]
fn characters_no_file_system_takes_become_underscores() {
    assert_eq!(
        names(None, &["zz_a/b", r"a\b:c*d?e", "q\"<x>|y", "tab\there\u{7f}", "nl\nx\u{85}"]),
        [
            n("zz_a_b.csv", true),
            n("a_b_c_d_e.csv", true),
            n("q__x__y.csv", true),
            n("tab_here_.csv", true),
            n("nl_x_.csv", true)
        ]
    );
    // A schema's characters too, each part on its own.
    assert_eq!(names(Some("s/x."), &["t"]), [n("s_x_.t.csv", true)]);
}

#[test]
fn a_trailing_dot_or_space_and_dot_only_names_are_never_paths() {
    assert_eq!(
        names(None, &["end.", "end ", "a. .", ".", "..", ".hidden", "", " lead"]),
        [
            n("end_.csv", true),
            n("end_~2.csv", true),
            n("a___.csv", true),
            n("_.csv", true),
            n("__.csv", true),
            n(".hidden.csv", false),
            n("_~2.csv", true),
            n(" lead.csv", false),
        ]
    );
}

#[test]
fn windows_device_names_get_an_underscore_after_them() {
    assert_eq!(
        names(
            None,
            &["CON", "nul", "Com1", "lpt9", "con.txt", "aux .x", "COM¹", "CONOUT$", "console", "com10", "xcon"]
        ),
        [
            n("CON_.csv", true),
            n("nul_.csv", true),
            n("Com1_.csv", true),
            n("lpt9_.csv", true),
            n("con_.txt.csv", true),
            n("aux _.x.csv", true),
            n("COM¹_.csv", true),
            n("CONOUT$_.csv", true),
            n("console.csv", false),
            n("com10.csv", false),
            n("xcon.csv", false),
        ]
    );
    // With a schema the first part is the schema's.
    assert_eq!(names(Some("prn"), &["t"]), [n("prn_.t.csv", true)]);
    assert_eq!(names(Some("s"), &["prn"]), [n("s.prn.csv", false)]);
}

#[test]
fn a_long_name_is_cut_on_a_character_and_keeps_a_stable_hash() {
    let long = "가".repeat(50); // 150 bytes
    let [f] = &file_names(None, &[long.as_str()], "csv")[..] else { panic!() };
    let stem = f.name.strip_suffix(".csv").unwrap();
    assert!(f.changed && stem.len() <= MAX_STEM_BYTES, "{}", stem.len());
    let (head, hash) = stem.rsplit_once('~').unwrap();
    assert!(long.starts_with(head) && head.chars().all(|c| c == '가'), "cut on a character: {head}");
    assert_eq!(hash.len(), 8);
    // The same on every build (FNV-1a, its low 32 bits).
    assert_eq!(hash, format!("{:08x}", crate::textfile::hash(long.as_bytes()) & 0xffff_ffff));
    // Two names alike up to the cut stay apart; one of 120 bytes is kept whole.
    let a = format!("{}a", "x".repeat(130));
    let b = format!("{}b", "x".repeat(130));
    let both = file_names(None, &[&a, &b], "csv");
    assert_ne!(both[0].name, both[1].name);
    assert!(!both[0].name.contains("~2") && !both[1].name.contains("~2"), "{both:?}");
    let exact = "y".repeat(MAX_STEM_BYTES);
    assert_eq!(names(None, &[&exact]), [n(&format!("{exact}.csv"), false)]);
}

#[test]
fn names_alike_without_case_get_a_number_in_the_listings_order() {
    assert_eq!(
        names(None, &["Users", "users", "USERS"]),
        [n("Users.csv", false), n("users~2.csv", true), n("USERS~3.csv", true)]
    );
    // Made alike by cleaning: the second gets the number.
    assert_eq!(
        names(None, &["zz_a_b", "zz_a/b", "zz_a:b"]),
        [n("zz_a_b.csv", false), n("zz_a_b~2.csv", true), n("zz_a_b~3.csv", true)]
    );
    // Unicode lowercase: a Greek capital and its small letter.
    assert_eq!(names(None, &["ΣΤ", "στ"]), [n("ΣΤ.csv", false), n("στ~2.csv", true)]);
}

#[test]
fn a_number_never_takes_a_name_another_table_has() {
    // `a~2` is a table's own name: the copy of `a` goes on to `~3`, and `a~2` keeps its own.
    assert_eq!(names(None, &["a", "A", "a~2"]), [n("a.csv", false), n("A~3.csv", true), n("a~2.csv", false)]);
    assert_eq!(names(None, &["a~2", "a", "A~2"]), [n("a~2.csv", false), n("a.csv", false), n("A~2~2.csv", true)]);
}

#[test]
fn a_number_still_fits_a_name_cut_to_the_limit() {
    let a = "x".repeat(200);
    let both = file_names(None, &[&a, &a], "csv");
    let stem = both[1].name.strip_suffix(".csv").unwrap();
    assert!(stem.ends_with("~2") && stem.len() <= MAX_STEM_BYTES, "{stem}");
    assert_ne!(both[0].name, both[1].name);
}
