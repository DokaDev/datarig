- MySQL and MariaDB: `# count exactly` in the filter dialog no longer crashes the app, or takes
  all its memory, when the answer states a length over 4 KiB beside a number it sent, as a proxy
  or an odd server may. The number was padded with zeros to that length; it is now listed as
  `value not shown` and cannot be ticked.
