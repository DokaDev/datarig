//! Saves, reads or deletes one password in the OS keychain, as datarig does it:
//!
//! ```text
//! keychain_entry set <account> <password>
//! keychain_entry get <account>      prints it, or "(none)"
//! keychain_entry delete <account>   prints "deleted", or "(none)"
//! keychain_entry -                  the same from each line of the input, all in one run
//! ```
//!
//! For `.github/scripts/keychain-test.sh`, which builds this file with the code of an older release
//! too: only what that release has can be used here.

use datarig_core::secret::{KeyringStore, SecretStore, Unavailable};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let store = KeyringStore::new();
    if args == ["-"] {
        for line in std::io::stdin().lines() {
            let line = line.expect("a line");
            match run(&store, &line.split(' ').collect::<Vec<_>>()) {
                Ok(a) => println!("{a}"),
                Err(e) => println!("failed: {e:?}"),
            }
        }
        return;
    }
    match run(&store, &args) {
        Ok(a) => println!("{a}"),
        Err(e) => {
            eprintln!("{e:?}");
            std::process::exit(1);
        }
    }
}

fn run(store: &KeyringStore, args: &[&str]) -> Result<String, Unavailable> {
    match *args {
        ["set", account, password] => store.set(account, password).map(|()| "saved".to_string()),
        ["get", account] => store.get(account).map(|p| p.unwrap_or_else(|| "(none)".into())),
        ["delete", account] => store.delete(account).map(|d| if d { "deleted" } else { "(none)" }.to_string()),
        _ => {
            eprintln!("usage: keychain_entry set <account> <password> | get <account> | delete <account>");
            std::process::exit(2);
        }
    }
}
