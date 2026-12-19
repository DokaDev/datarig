- `y` in the Monitor tab no longer copies a statement only the start of which was read (the
  list's first characters, or a text the server cut): run alone, a cut statement could change
  more rows than the whole one. The status line says why; `o` still opens it in a console, not run.
- A read that follows a cancel or an end up and never gets an answer is given up on after 30
  seconds (the action list says so), so the later reads of that action still go.
