use super::*;

#[test]
fn the_declared_type_gives_the_kind_by_the_affinity_rules() {
    for (declared, kind) in [
        ("INTEGER", ValueKind::Integer),
        ("bigint", ValueKind::Integer),
        // `INT` wins over the text rule, as in the library ("CHARINT" is an integer).
        ("CHARINT", ValueKind::Integer),
        ("VARCHAR(10)", ValueKind::Text),
        ("clob", ValueKind::Text),
        ("BLOB", ValueKind::Bytes),
        ("REAL", ValueKind::Float),
        ("double precision", ValueKind::Float),
        ("FLOAT", ValueKind::Float),
        // Numeric affinity and no type hold values of any storage class.
        ("NUMERIC", ValueKind::Other),
        ("DECIMAL(10,2)", ValueKind::Other),
        ("BOOLEAN", ValueKind::Other),
        ("DATETIME", ValueKind::Other),
        ("", ValueKind::Other),
    ] {
        assert_eq!(kind_of(declared), kind, "{declared}");
    }
}

#[test]
fn each_value_is_written_by_its_storage_class() {
    assert_eq!(cell(ValueRef::Null), None);
    assert_eq!(cell(ValueRef::Integer(i64::MIN)).as_deref(), Some("-9223372036854775808"));
    assert_eq!(cell(ValueRef::Text("é".as_bytes())).as_deref(), Some("é"));
    assert_eq!(cell(ValueRef::Blob(&[0, 0xAB])).as_deref(), Some("0x00AB"));
    // Text that is not UTF-8 is shown as its bytes, never with replacement characters.
    assert_eq!(cell(ValueRef::Text(&[0x61, 0xFF])).as_deref(), Some("0x61FF"));
}

#[test]
fn a_real_reads_back_as_the_same_double() {
    for f in [1.0, 0.1, 1.0 / 3.0, -2.5e-7, 1e300, f64::MIN_POSITIVE, f64::MAX] {
        let text = cell(ValueRef::Real(f)).unwrap();
        assert_eq!(text.parse::<f64>().unwrap().to_bits(), f.to_bits(), "{text}");
    }
    assert_eq!(cell(ValueRef::Real(1.0)).as_deref(), Some("1.0"));
    assert_eq!(cell(ValueRef::Real(f64::INFINITY)).as_deref(), Some("Inf"));
    assert_eq!(cell(ValueRef::Real(f64::NEG_INFINITY)).as_deref(), Some("-Inf"));
}

/// What a column is declared to hold is read from how its declaration starts: a word within a
/// longer one says nothing.
#[test]
fn the_declaration_says_what_text_stands_for_by_how_it_starts() {
    let by = |text, flag| CellRule::ByClass { text, flag };
    for declared in ["DATE", "date", "DATETIME", "TIME", "TIMESTAMP", "timestamp with time zone", "TIME(6)"] {
        assert_eq!(cells_of(declared), by(CellKind::Date, false), "{declared}");
    }
    for declared in ["JSON", "jsonb", "UUID"] {
        assert_eq!(cells_of(declared), by(CellKind::Structured, false), "{declared}");
    }
    for declared in ["BOOL", "boolean"] {
        assert_eq!(cells_of(declared), by(CellKind::Plain, true), "{declared}");
    }
    for declared in ["", "TEXT", "VARCHAR(20)", "UPDATED_BY", "RUNTIME", "CANDIDATE", "LIFETIME", "NOTBOOL", "MYJSON"] {
        assert_eq!(cells_of(declared), by(CellKind::Plain, false), "{declared}");
    }
}
