- SQLite: opening a database file as text (`:e`) or choosing it for an import while a transaction was
  open in it dropped the transaction's lock on Linux and macOS. **Another program could then save
  rows that your commit erased.** datarig refuses such a file now while a connection has it open, and
  does not replace it by a save or an export either.
- SQLite: when the file fails with an I/O error at a commit, a write, an Apply or an import, datarig
  says that it is not known whether the changes were kept. It said that they were gone, though they
  could be in the file.
