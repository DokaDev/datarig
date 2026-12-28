- Saved queries with two datarig windows, when `scripts.toml` was broken for a while: a query renamed
  meanwhile keeps the connection that the other window gave it, and a connection deleted meanwhile does not
  stay in the file. When it is not clear which connection a renamed query had, it has none, and datarig
  says so.
- A `scripts.toml` that was emptied or removed while datarig ran is written again at the next save, also
  when no connection changed. Before, quitting could leave it empty.
- A closed tab that you bring back says when another connection is saved for its query by now.
