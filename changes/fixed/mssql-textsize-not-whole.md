- SQL Server: after `SET TEXTSIZE n` in a tab, `varchar(max)`, `nvarchar(max)`,
  `varbinary(max)`, `text`, `ntext` and `image` values came cut at `n` bytes and were copied,
  exported and used to find a row as if whole; an edit of a row found by its values could
  change another row. Such a column is now marked: still shown, but every copy, export, filter
  by value and edit that must find its row refuses it and says why.
