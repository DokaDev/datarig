- Once an open transaction has sat idle past `tx_idle_warning`, the status bar counts down to its
  end: `rolls back in 4:30` for `tx_idle_rollback`, `session closes in 4:30` for a shorter
  `idle_disconnect`. When it is in another tab, the status bar names the tab.
- The mark of such a transaction changes its shape, not only its colour: `◆!` instead of `◆` in the
  tab bar, the explorer and the status bar. The explorer shows it for a failed transaction too.
