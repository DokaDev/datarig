# Files

A `.sql` file from anywhere on disk opens in a tab of its own. It is saved only when you ask,
and nothing you type is lost meanwhile: text that is not in the file yet is kept by datarig
until you save it, close the tab or drop the changes.

## Open a file

- `:e <path>` opens a file. A path starts with `/`, `~`, `./` or `../` (on Windows also with a
  drive such as `C:\` or `C:/`, or with `\\` for a share). Anything else is a saved query's
  name, so `:e reports/daily` still opens that saved query. Relative paths start from the
  folder datarig was started from.
- The `:` line completes a path from the names in its folder: `Tab` picks a name, a folder goes
  into the path and a file opens. Until you pick a name, `Enter` takes the path as you typed it.
- `Space f o` opens the file browser in the folder datarig was started from, else in your home
  folder. `.sql` files are drawn as they are and other files dimmed, but any file opens. Type to
  filter, or type a path (`~` is your home folder); `.` shows hidden files; `←` and `→` close and
  open folders.
- A file inside the saved queries' folder opens as that saved query.
- Each file has one tab: opening it again, also through a link or another spelling of its path,
  goes to its tab.
- A new file tab takes the active tab's connection, as a new console does. With no connection
  profile at all, `:e <path>` and `Space f o` work from the welcome panel too.

The tab is named after the file, and the pane's title shows its path, with `~` for your home
folder (shortened from the left when the pane is narrow).

## Save

- `Ctrl+S` and `:w` write the tab's file. `*` in the tab means that what you see is not in the
  file yet. The status line then says "Not saved to the file yet" (a warning or an error it shows
  keeps its place), and its hints start with the keys that save the tab.
- `:w <path>` and `Space f a` (the file browser) save the tab as a file. In the browser, a name
  you type is a file in the folder shown. Saving over another file that exists asks first, and
  `Enter` keeps that file. The tab shows the new file from then on.
- A console saved as a file becomes a file tab; its console goes to the trash, as on close, and
  `:recover` brings it back.
- A write goes to a new file that then takes the old one's place, so a crash or a full disk
  never leaves half a file. A link is written through to its target, and the file keeps its
  permissions. A hard link is split, and extended attributes and ACLs are not carried over.

## Encodings and line endings

- UTF-8, with or without a byte order mark, and UTF-16 behind its byte order mark open. The
  mark is never sent to the server, and a save writes the file back in its own encoding, with
  its mark.
- Any other encoding is not opened ("Not opened: query.sql is not UTF-8 or UTF-16 text"), so no
  character is ever lost or changed.
- A file whose every line ends with CRLF is edited as lines and written back with CRLF; its
  statements are sent with CRLF, as the file holds them. A file that mixes LF and CRLF is kept
  byte for byte, with the CR in its lines.

## Limits and refusals

- Files over 20 MiB are not opened, and the message names the file's size and the limit.
- A file whose path is not UTF-8 text, and a file that cannot be read, are not opened.
- A read-only file (no write permission) opens, and the pane's title says "read-only file".
  Saving it is refused with a message that points to `:w <path>`, which saves a copy.
  datarig never changes a file's permissions.
- A folder that cannot be written refuses the save, and `:w <path>` saves elsewhere.

## Changed on disk

datarig does not watch files. It looks at a tab's file when you enter the tab and before each
write, by its time, size and content.

- A tab without changes of its own is reloaded, with the notice "Reloaded query.sql: it changed
  on disk".
- A tab with changes keeps them. Its next save asks: `r` reloads the file, `o` writes over it,
  `Esc` decides later.
- `:e!` reloads the file from disk, and asks first when that would drop changes.

## Closing, quitting and the next start

- Closing a tab with `*` asks: `s` saves, then closes; `d` closes and drops the changes;
  `Enter` or `Esc` keeps the tab open.
- Quitting asks nothing. The text that is not in its file yet is kept in datarig's state folder
  (a private folder, readable by you only), and the next start brings the tab back with `*` and
  that text, which wins over the file.
- At that start, a file that changed since its tab last saw it comes back with the question of
  a changed file pending. A file that is gone comes back only when its tab had text that was not
  saved, and `:w` writes it again; otherwise its tab is left out, with a notice.
- While another datarig is running, this one keeps no copies, so closing a tab with `*` and
  quitting ask first.

A file's text never goes to the error log or a notice; messages name the file only.
