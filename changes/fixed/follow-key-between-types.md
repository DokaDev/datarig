- Following a key between columns of different types (`g d`, `g r` and the peek, `K`) no longer shows the
  wrong rows, or none: where the two types may compare differently, such as `char` and `text` on
  PostgreSQL or two `ENUM`s with their values in another order on MySQL and MariaDB, it is refused and the
  status line says why. The Relations view shows the count of such a key as a grey `N`.
