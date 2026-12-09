# A table's links in the Relations tab: the cards of the tables it references and of those that
# reference it, focus lighting one line at a time, the columns shown, a neighbour taken as the
# start and back, then a foreign key followed from a cell to the row it references.
Require datarig
Source settings.tape

Hide
Type "datarig acme-staging"
Enter
Wait+Screen /Connected to acme-staging/
Wait+Screen /store/
Type "jjj"
Type "l"
Wait+Screen /orders/
Type "jjjj"
Sleep 300ms
Show

Sleep 1s
# E on the explorer's table: its links, every one lit while the start has the focus.
Type "E"
Wait+Screen /Start: store\.orders/
Wait+Screen /its 2 links lit/
Sleep 1.5s
Screenshot relations.png

# Focus on a card lights its line and the key rows at both ends.
Type "h"
Wait+Screen /orders\.customer_id → customers\.id/
Sleep 1.2s
Type "l"
Sleep 400ms
Type "l"
Wait+Screen /order_items\.order_id → orders\.id/
Sleep 1.2s

# The columns each card shows: table names, every column, then keys only again.
Type "c"
Wait+Screen /Columns: table names/
Sleep 1s
Type "c"
Wait+Screen /Columns: every column/
Sleep 1s
Type "c"
Wait+Screen /Columns: keys only/
Sleep 600ms

# Enter starts again from the focused neighbour, whose own links fan out; j and k walk a lane.
Enter
Wait+Screen /Start: store\.order_items/
Sleep 1.2s
Type "h"
Sleep 400ms
Type "j"
Wait+Screen /order_items\.product_id → products\.id/
Sleep 1s
Type "k"
Wait+Screen /order_items\.order_id → orders\.id/
Sleep 1s
# Backspace goes back to the earlier start.
Backspace
Wait+Screen /Start: store\.orders/
Sleep 1.2s

# The start's rows in a table tab, and g d on a customer_id: the customer it references.
Type "t"
Wait+Screen /Heron Express/
Wait+Screen /Enter view cell/
Sleep 600ms
Type "l"
Sleep 500ms
Type "gd"
Wait+Screen /id = 1920/
Wait+Screen /Ada Quillfeather/
Sleep 2s
