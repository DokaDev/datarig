//! What a read-only policy may still let run of the calls the classifier could not check
//! ([`Risk::unchecked_calls`](super::Risk::unchecked_calls)): the built-ins PostgreSQL 18
//! adds, when a call qualifies them with `pg_catalog`, and the functions an environment allows
//! (`read_only_functions`).
//!
//! The classifier itself knows PostgreSQL 17's built-ins only ([`super::BUILTINS`]), so its
//! answer does not depend on the server and can be kept. No server version is used: a call of
//! a PostgreSQL 18 name qualified with `pg_catalog` is the built-in on PostgreSQL 18, and fails
//! on an older server, which has no such function there (only a superuser can create one in
//! `pg_catalog`). An unqualified one may be a function of another schema on an older server,
//! so it runs only when the environment allows it. The environment's lists are applied when a
//! read-only policy decides ([`super::Risk::read_only_in`]).

/// The names of the functions PostgreSQL 18 adds to its catalog (the `pg_proc` rows of
/// `pg_catalog` that initdb creates, `oid < 10000`) that PostgreSQL 17 does not have, one per
/// line in byte order: the server's own list less [`super::BUILTINS`] (and less the names of
/// [`super::RUNS_CODE`], none of which are new). Those that act on the server are in
/// [`super::SERVER_ACTIONS`] and [`super::SERVER_FILES`] too, which a read-only policy refuses
/// however they are called.
pub const BUILTINS_18: &str = include_str!("builtins_18.txt");

/// Whether `name` (as PostgreSQL folds it) is a function PostgreSQL 18 adds ([`BUILTINS_18`]).
pub fn builtin_18(name: &str) -> bool {
    static SORTED: std::sync::OnceLock<Vec<&str>> = std::sync::OnceLock::new();
    SORTED.get_or_init(|| BUILTINS_18.lines().collect()).binary_search(&name).is_ok()
}

/// What a read-only policy may let run beyond the built-ins the classifier checks
/// ([`super::Risk::read_only_in`]). The default lets nothing more run than PostgreSQL 18's
/// built-ins called in `pg_catalog`, on PostgreSQL.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadOnlyContext {
    /// The functions the environment allows on read-only (`read_only_functions`), on
    /// PostgreSQL, MySQL and MariaDB.
    pub allowed: Vec<AllowedFunction>,
    /// PostgreSQL: the functions of the extensions the environment allows on read-only
    /// (`read_only_extensions`), as the database's catalog lists them.
    pub extensions: ExtensionLookup,
    /// The extensions the environment allows (`read_only_extensions`), as written.
    pub wanted_extensions: Vec<String>,
    /// PostgreSQL: the built-ins PostgreSQL 18 adds ([`BUILTINS_18`]) run called without a
    /// schema too (`uuidv7()`): the session that runs the statement reported version 18 or later
    /// and reaches the server directly, so that server is the one that reported it. Such a call
    /// is then trusted as every PostgreSQL 17 built-in called without a schema is.
    pub unqualified_18: bool,
}

/// What the database's catalog says of the extensions an environment allows on read-only
/// (`read_only_extensions`): read by the app's metadata session for the tab's database and
/// connection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ExtensionLookup {
    /// The environment allows no extension.
    #[default]
    None,
    /// Not read yet for this database and connection.
    Pending,
    /// The read failed: nothing of the extensions runs.
    Failed,
    /// The catalog's answer.
    Read(ExtensionFunctions),
}

/// The functions of the allowed extensions installed in a database, and every other function
/// that has the name of one of them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExtensionFunctions {
    /// The allowed extensions installed in the database.
    pub installed: Vec<String>,
    /// The allowed extensions' functions, and the functions of the same names outside them.
    pub functions: Vec<CatalogFunction>,
}

/// A function of the catalog ([`ExtensionFunctions`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogFunction {
    /// Its schema.
    pub schema: String,
    /// Its name.
    pub name: String,
    /// The allowed extension it belongs to; `None` for a function that only shares a name with
    /// one of theirs.
    pub extension: Option<String>,
}

/// Why a call a read-only policy refuses was not let run ([`ReadOnlyContext::hint`]): what the
/// refusal adds to its reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallHint {
    /// An unqualified call of a built-in PostgreSQL 18 adds ([`BUILTINS_18`]): it runs called
    /// as `pg_catalog.f()`, or added to `read_only_functions`.
    NewerBuiltin,
    /// Nothing allows it: it could be added to `read_only_functions`.
    NotAllowed,
    /// The allowed extensions' functions are not read yet.
    ExtensionsPending,
    /// Reading the allowed extensions' functions failed.
    ExtensionsFailed,
    /// Allowed extensions that the database does not have, named.
    NotInstalled(Vec<String>),
    /// A call of an allowed extension's function's name that another function shares (in the
    /// call's schema, or anywhere for an unqualified call), or in a schema the extension's
    /// function is not in: which one runs is not certain.
    SharedName,
}

impl ReadOnlyContext {
    /// Whether a PostgreSQL call by `name` (its names as the parse tree gives them: `["f"]`,
    /// `["s", "f"]`, `["db", "s", "f"]`) may run: a built-in PostgreSQL 18 adds called in
    /// `pg_catalog` (also with a database), or without a schema where the session runs on such a
    /// server ([`ReadOnlyContext::unqualified_18`]); or an allowed function.
    pub fn lets_run(&self, name: &[String]) -> bool {
        let newer = matches!(name, [s, f] | [_, s, f] if s == "pg_catalog" && builtin_18(f));
        let bare = matches!(name, [f] if self.unqualified_18 && builtin_18(f));
        newer || bare || self.allows(name)
    }

    /// Whether the environment allows a PostgreSQL call by `name`: in `read_only_functions`, or
    /// a function of an extension in `read_only_extensions`.
    pub fn allows(&self, name: &[String]) -> bool {
        self.allowed.iter().any(|a| a.matches(name)) || self.extension_function(name)
    }

    /// Whether a MySQL or MariaDB call `call` may run: in `read_only_functions`
    /// ([`AllowedFunction::matches_stored`]), and not measured by `EXPLAIN ANALYZE`
    /// ([`StoredCall::measured`]). Nothing of PostgreSQL's applies (its built-ins, `pg_catalog`,
    /// extensions).
    pub fn lets_run_stored(&self, call: &StoredCall) -> bool {
        !call.measured && self.allowed.iter().any(|a| a.matches_stored(call))
    }

    /// Whether a call by `name` is an allowed extension's function, whichever of the
    /// functions of that name the server picks: one of them belongs to an allowed extension,
    /// and no function outside the allowed extensions has that name, in that schema when the
    /// call names one (also with a database), in any schema when it does not (the search path
    /// picks then; unqualified calls never find functions of `pg_temp`). Overloads count: a
    /// function of the user's with the extension function's name and other arguments in the
    /// same schema may be the one the arguments pick.
    fn extension_function(&self, name: &[String]) -> bool {
        let ExtensionLookup::Read(read) = &self.extensions else { return false };
        let (schema, f) = match name {
            [f] => (None, f),
            [s, f] | [_, s, f] => (Some(s), f),
            _ => return false,
        };
        let named = |c: &&CatalogFunction| &c.name == f && schema.is_none_or(|s| &c.schema == s);
        let mut same = read.functions.iter().filter(named).peekable();
        same.peek().is_some() && same.all(|c| c.extension.is_some())
    }

    /// What the refusal of a PostgreSQL call by `name` should add to its reason.
    pub fn hint(&self, name: &[String]) -> CallHint {
        if let [f] = name
            && builtin_18(f)
        {
            return CallHint::NewerBuiltin;
        }
        match &self.extensions {
            ExtensionLookup::None => CallHint::NotAllowed,
            ExtensionLookup::Pending => CallHint::ExtensionsPending,
            ExtensionLookup::Failed => CallHint::ExtensionsFailed,
            ExtensionLookup::Read(read) => {
                let f = name.last();
                if read.functions.iter().any(|c| c.extension.is_some() && Some(&c.name) == f) {
                    return CallHint::SharedName;
                }
                let wanted = self.wanted_extensions.iter();
                let missing: Vec<String> = wanted.filter(|e| !read.installed.contains(e)).cloned().collect();
                if missing.is_empty() { CallHint::NotAllowed } else { CallHint::NotInstalled(missing) }
            }
        }
    }
}

/// A function an environment lets a read-only policy call (`read_only_functions`): its names as
/// PostgreSQL reads them, as MySQL and MariaDB read them, and the entry as written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowedFunction {
    /// How PostgreSQL reads the entry: folded as PostgreSQL folds names (lower case unless
    /// quoted). `None` for an entry with a name in backticks, which no PostgreSQL call is written
    /// as: it never matches one.
    pub postgres: Option<FunctionName>,
    /// How MySQL and MariaDB read the entry: each name without its quotes, as written (a
    /// database name is compared as written, a function's name whatever its case).
    pub mysql: FunctionName,
    /// The entry as written in the config (shown, and written back unchanged).
    pub entry: String,
}

/// The names of an entry of `read_only_functions` ([`AllowedFunction`]) as one engine reads
/// them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionName {
    /// The schema (PostgreSQL) or the database (MySQL, MariaDB), when the entry names one
    /// (`public.crypt`, `app.f`).
    pub schema: Option<String>,
    /// The function's name.
    pub name: String,
}

impl AllowedFunction {
    /// The entry `entry`: one name, or two separated by a `.` (a schema or database and the
    /// function), each plain or quoted with `"` (`st_x`, `public.crypt`, `"MyFn"`, `app."Fn"`), or
    /// with backticks as MySQL quotes (`` `my fn` ``, `` app.`Fn` ``). PostgreSQL reads one without
    /// backticks with its own parser, folded to lower case unless quoted; MySQL and MariaDB read
    /// each name as written, without its quotes. `None` when it is not one or two names (empty,
    /// three names, arguments, anything else) or, without backticks, PostgreSQL's parser does not
    /// read it as a function's name (a keyword such as `select`).
    pub fn parse(entry: &str) -> Option<Self> {
        let parts = names(entry.trim())?;
        let backticks = parts.iter().any(|(_, quote)| *quote == Some('`'));
        let postgres = if backticks { None } else { Some(postgres_name(entry)?) };
        let mut unquoted = parts.into_iter().map(|(name, _)| name);
        let mysql = match (unquoted.next(), unquoted.next()) {
            (Some(name), None) => FunctionName { schema: None, name },
            (Some(schema), Some(name)) => FunctionName { schema: Some(schema), name },
            (None, _) => return None,
        };
        Some(Self { postgres, mysql, entry: entry.to_string() })
    }

    /// Whether a PostgreSQL call by `name` is this function: one without a schema matches the
    /// name however it is qualified; one with a schema only a call qualified with that schema
    /// (also with a database), never an unqualified one, which the search path resolves. An entry
    /// PostgreSQL does not read (backticks) matches none.
    pub fn matches(&self, name: &[String]) -> bool {
        let Some(own) = &self.postgres else { return false };
        let Some((f, qualifiers)) = name.split_last() else { return false };
        if *f != own.name {
            return false;
        }
        match &own.schema {
            None => true,
            Some(s) => matches!(qualifiers, [q] | [_, q] if q == s),
        }
    }

    /// Whether a MySQL or MariaDB call `call` is this function: its name the same whatever its
    /// case (routine names are not case-sensitive; compared by ASCII case only, so a name that
    /// differs otherwise never matches), and the database exactly as written. One without a
    /// database matches the name unqualified (whichever function the server finds by it: a
    /// loadable one, else the stored one of the session's database) and qualified with any
    /// database; one with a database only a call qualified with that database, never an
    /// unqualified one, whose database the text does not show. A call written with more names
    /// than a database and its function (a package's function on MariaDB) matches none.
    pub fn matches_stored(&self, call: &StoredCall) -> bool {
        let Some((f, qualifiers)) = call.names.split_last() else { return false };
        if !f.eq_ignore_ascii_case(&self.mysql.name) {
            return false;
        }
        match (&self.mysql.schema, qualifiers) {
            (None, [] | [_]) => true,
            (Some(d), [q]) => q == d,
            _ => false,
        }
    }
}

/// A call in MySQL or MariaDB text of a function that is not a built-in
/// ([`Risk::stored_calls`](super::Risk::stored_calls)): a stored function, or a loadable one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredCall {
    /// Its names without their quotes, as written: `["f"]`, `["db", "f"]`.
    pub names: Vec<String>,
    /// The call as the text writes it (`db.f`, `` `F` ``): what a refusal names.
    pub written: String,
    /// It runs inside `EXPLAIN ANALYZE` (or MariaDB's `ANALYZE` of a statement), whose rollback
    /// does not undo a write to a table that is not transactional: nothing lets it run on a
    /// read-only policy.
    pub measured: bool,
}

/// PostgreSQL's reading of entry `entry` (one or two names, [`names`]): `SELECT <entry>()` read
/// by PostgreSQL's own parser. `None` when that is not a call of a function by that name.
fn postgres_name(entry: &str) -> Option<FunctionName> {
    let stmts = super::parse(&format!("SELECT {entry}()"))?;
    let [stmt] = stmts.as_slice() else { return None };
    let (_, select) = super::node(stmt).filter(|(k, _)| *k == "SelectStmt")?;
    let [target] = select["target_list"].as_array()?.as_slice() else { return None };
    let (_, target) = super::node(target).filter(|(k, _)| *k == "ResTarget")?;
    if target["name"].as_str().is_some_and(|n| !n.is_empty()) {
        return None;
    }
    let (_, call) = super::node(&target["val"]).filter(|(k, _)| *k == "FuncCall")?;
    let names: Vec<&str> = call["funcname"].as_array()?.iter().filter_map(super::text).collect();
    match names.as_slice() {
        [f] => Some(FunctionName { schema: None, name: f.to_string() }),
        [s, f] => Some(FunctionName { schema: Some(s.to_string()), name: f.to_string() }),
        _ => None,
    }
}

/// The names of `text` when it is one name or two separated by a `.`, nothing else: each a plain
/// identifier (a letter or `_`, then letters, digits, `_` or `$`), as written, or a quoted one
/// (`"…"`, `""` for a quote inside; `` `…` ``, ``` `` ``` for a backtick inside), without its
/// quotes, with the quote it was written in; no blanks, comments or words around them. A keyword
/// is left to the parser, which rejects it as a function name.
fn names(text: &str) -> Option<Vec<(String, Option<char>)>> {
    let mut chars = text.chars().peekable();
    let mut out = Vec::new();
    loop {
        match chars.next() {
            Some(q @ ('"' | '`')) => {
                let mut name = String::new();
                loop {
                    match chars.next() {
                        Some(c) if c == q && chars.peek() == Some(&q) => {
                            chars.next();
                            name.push(q);
                        }
                        Some(c) if c == q => break,
                        Some(c) => name.push(c),
                        None => return None,
                    }
                }
                if name.is_empty() {
                    return None;
                }
                out.push((name, Some(q)));
            }
            Some(c) if c.is_alphabetic() || c == '_' => {
                let mut name = c.to_string();
                while let Some(c) = chars.next_if(|c| c.is_alphanumeric() || *c == '_' || *c == '$') {
                    name.push(c);
                }
                out.push((name, None));
            }
            _ => return None,
        }
        match chars.next() {
            None => return (out.len() <= 2).then_some(out),
            Some('.') if out.len() < 2 => {}
            Some(_) => return None,
        }
    }
}
