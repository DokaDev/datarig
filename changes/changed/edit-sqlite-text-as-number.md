- **Worth checking.** SQLite: a column whose type is not named as text or as numbers (`STRING`,
  `DATETIME`, …) takes a value only when it stays as typed. SQLite reads such a type as one of numbers:
  `+821012345678` became `821012345678` and `1.50` became `1.5`, saying nothing. The cell now says what
  would be stored. Values typed or pasted there before may have lost a sign, a zero or a blank; a
  column made as `TEXT` keeps every character.
