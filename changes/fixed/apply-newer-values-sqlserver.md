- **Worth checking.** On SQL Server, applying an edit could overwrite, without a word, a value that another program had
  changed since it was read, and a delete could remove a row that had changed. This happened for `float`, `real`, `xml`,
  `datetimeoffset`, `text`, `ntext`, `image`, alias types and text that cannot be decoded, and with a delete also for
  `geography`, `geometry`, `hierarchyid` and `sql_variant`. Now every column is checked, whatever its type. If a value
  was changed, nothing is applied and datarig says so.
- SQL Server 2025: a `json` value is checked in the same way. Of a `vector` the server shows only eight digits of each
  number. Only these are checked, and datarig says so before the changes are applied.
- SQL Server: a cell with a very long text can be edited, and its row deleted. Before, datarig said that it can't apply
  the change.
