use super::*;

#[test]
fn a_position_counts_characters_from_one() {
    let sql = "SELECT 1 +";
    assert_eq!(ServerMessage::byte_offset(sql, 1), Some(0));
    assert_eq!(ServerMessage::byte_offset(sql, 10), Some(9));
    assert_eq!(&sql[ServerMessage::byte_offset(sql, 8).unwrap()..], "1 +");
}

#[test]
fn a_position_in_multibyte_text_lands_on_a_character_boundary() {
    // Two, three and four bytes before the name.
    let sql = "SELECT 'é€𝄞' FROM t";
    let at = ServerMessage::byte_offset(sql, 19).expect("in the text");
    assert_eq!(at, "SELECT 'é€𝄞' FROM ".len());
    assert_eq!(&sql[at..], "t");
    assert_eq!(ServerMessage::byte_offset(sql, 10), Some("SELECT 'é".len()));
}

#[test]
fn a_position_outside_the_text_is_none() {
    assert_eq!(ServerMessage::byte_offset("SELECT 1", 0), None);
    assert_eq!(ServerMessage::byte_offset("SELECT 1", 9), None);
    assert_eq!(ServerMessage::byte_offset("é", 2), None);
    assert_eq!(ServerMessage::byte_offset("", 1), None);
    assert_eq!(ServerMessage::byte_offset("SELECT 1", u32::MAX), None);
}

#[test]
fn a_server_message_reads_and_prints_as_its_text() {
    let plain = DbError::Server("ERROR: division by zero".into());
    assert_eq!(format!("{plain:?}"), "Server(\"ERROR: division by zero\")");
    let DbError::Server(m) = &plain else { unreachable!() };
    assert!(m.contains("division"));
    assert_eq!(m.to_string(), "ERROR: division by zero");
    let pointed =
        ServerMessage { text: "ERROR: x".into(), position: Some(3), hint: Some("h".into()), ..Default::default() };
    assert_eq!(DbError::Server(pointed.clone()).raw(), "ERROR: x");
    assert!(format!("{pointed:?}").contains("position: Some(3)"));
}

/// Never asked: the kind of the value does not depend on its storage class.
fn unasked() -> Option<StorageClass> {
    panic!("the storage class was asked for")
}

#[test]
fn a_column_shows_its_values_as_its_kind_says_and_text_plain() {
    use CellKind::*;
    for (kind, want) in [
        (ValueKind::Integer, Number),
        (ValueKind::Decimal, Number),
        (ValueKind::Float, Number),
        (ValueKind::Bool, Boolean),
        (ValueKind::Date, Date),
        (ValueKind::Time, Date),
        (ValueKind::Timestamp, Date),
        (ValueKind::TimestampTz, Date),
        (ValueKind::Interval, Date),
        (ValueKind::Json, Structured),
        (ValueKind::Bytes, Structured),
        (ValueKind::Bit, Structured),
        (ValueKind::Array(ArrayElement::Number), Structured),
        (ValueKind::Text, Plain),
        (ValueKind::Other, Plain),
    ] {
        let column = ColumnMeta::new("c".into(), "t".into(), kind, None);
        assert_eq!(column.cell_kind("1", unasked), want, "{kind:?}");
    }
    // Text a catalogue says holds JSON documents (MariaDB's JSON), whose kind stays text.
    let json = ColumnMeta { json: true, ..ColumnMeta::new("c".into(), "longtext".into(), ValueKind::Text, None) };
    assert_eq!(json.cell_kind("{}", unasked), Structured);
}

#[test]
fn a_number_standing_for_a_boolean_is_one_only_while_it_is_0_or_1() {
    for (v, want) in [
        ("0", CellKind::Boolean),
        ("1", CellKind::Boolean),
        ("2", CellKind::Number),
        ("-1", CellKind::Number),
        ("10", CellKind::Number),
    ] {
        assert_eq!(CellRule::ZeroOne.of(v, unasked), want, "{v}");
    }
}

#[test]
fn a_value_of_any_class_is_told_by_its_own_and_its_text_by_the_declaration() {
    use StorageClass::*;
    let date = CellRule::ByClass { text: CellKind::Date, flag: false };
    let flag = CellRule::ByClass { text: CellKind::Plain, flag: true };
    for (rule, v, class, want) in [
        (date, "2026-12-22", Some(Text), CellKind::Date),
        // Seconds since 1970, or a Julian day: a number, whatever the column is declared.
        (date, "1782000000", Some(Integer), CellKind::Number),
        (date, "2461000.5", Some(Real), CellKind::Number),
        (date, "0x41", Some(Blob), CellKind::Structured),
        (date, "0xFF", Some(TextNotUtf8), CellKind::Structured),
        (flag, "1", Some(Integer), CellKind::Boolean),
        (flag, "2", Some(Integer), CellKind::Number),
        // Text that spells it is no boolean of the column's.
        (flag, "1", Some(Text), CellKind::Plain),
        // Not known (a value an Apply wrote): never guessed from its form.
        (flag, "1", None, CellKind::Plain),
        (date, "2026-12-22", None, CellKind::Plain),
    ] {
        assert_eq!(rule.of(v, || class), want, "{v} {class:?}");
    }
}
