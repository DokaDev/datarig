- When the server ended only the explorer's session of a connection, connecting it again (`Enter` or expanding it in
  the explorer, a new console, the server monitor) closed the sessions of its tabs too, and the server rolled back
  their open transactions without a word. Now they stay, also when the reconnect fails or is cancelled, and so do an
  import and an export that run. Only your own disconnect closes them, and it asks first.
