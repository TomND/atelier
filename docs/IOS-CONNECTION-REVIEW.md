# WI-032: iPhone connections and tunnel setup

Source review of `e47d3e57`. Fix socket ownership and notification-driven
launches first. A late callback can disconnect the replacement socket, and
opening an old alert can restart a stopped session. The schedules below are
derived from code; their frequency on a phone is unknown.

## Checks to make before changing the code

Use controlled callbacks and a fake clock. A and B are successive sockets for
one machine; a second machine should stay online throughout. These are test
specifications, not results from a device.

| Schedule | What to assert |
|---|---|
| Hold A before open, request reconnect, open B, then deliver A's open, bytes and close separately | Only B attaches and supplies bytes. B stays online; no extra retry. |
| Pair the same address again while a renewal from the previous connection waits on the main queue | Reload the store: the new pairing survives. |
| Background at 0 s, activate at 10 s, background at 20 s, advance to 25 s | The second background interval is still running unless iOS expired it. |
| Deliver a later renewal over the socket, then an earlier one by silent push | Reload the store and reconnect using the later renewal. |
| Run setup with a disposable home, an existing legacy manifest and a destination that rejects writes | A failed setup leaves the last working configuration available. |
| Keep a listener on 47600, configure 47700, request a QR with fake tunnel discovery | The printed listener and QR agree, or pairing stops with a restart instruction. |
| Queue a session alert, stop the mock session, then tap the alert while offline and reconnect | No launch until explicit Start or Resume. Count launch messages rather than looking only at the screen. |

## What can go wrong

### 1. Retry during the WebSocket upgrade can break the next connection

`ios/Atelier/Core/ServiceConnection.swift:127–166,182–187` detaches the
Rust client and drops its Swift reference to A. Before `onOpen`, Rust has
no link to detach. A's URLSession still holds its delegate. Neither retry
nor background suspension explicitly closes that pending socket.

Suppose B opens first. When A opens, its closure still calls `attach`.
In `crates/canvas-mobile/src/client.rs:122–160`, `attach` installs A and
then closes B. B's synchronous `finish` callback calls `transportClosed`,
which takes **the current link**, now A. The identity check in
`transportEnded` runs afterwards and only protects the Swift bookkeeping.
Likewise `receive` feeds the current inbox regardless of the sender.
`WebSocketTransport.swift:44–60,79–88,104–106` deduplicates close but
does not fence open or a successful receive.

Retire pending sockets explicitly. Serialize ownership changes with delivery
of open, bytes and close before they reach Rust. Avoid holding a nonrecursive
lock across `attach` or `detach`: both can call back into Swift synchronously.

There is a second boundary inside Rust. In `client.rs:881–900`, pause A
after `disconnected` releases the link lock but before it clears pending
calls. Let B connect and issue a call, then resume A. The shared pending
map and state are now B's. Test that B's reply still arrives and it stays
online. Scope cleanup to the retiring generation, including state changes,
not just removal of the link.

### 2. An alert can turn a view into a launch

`App/AtelierApp.swift:17–24` routes the notification through `AppModel.open`
and `Features/Sessions/HomeView.swift:224–226,241–245,256–259` to a terminal.
`Features/Terminal/TerminalScreen.swift:132–136,322–354` waits for the grid,
session and online state. If the session is stopped but eligible, `start()`
calls `openSession` rather than just `openTerminal`. The former calls
`launch` (`canvas-mobile/src/client.rs:290–301`). A delayed notification
can therefore resume work without an explicit resume action. Preserve view
intent through reconnect and require an explicit action for a stopped box.

### 3. Re-pairing and renewal can overwrite newer records

* **Old connection, same local ID.** `App/AppModel.swift:96–115,191–211`
  preserves the UUID when replacing a pairing. If a view still retains the
  old connection, its queued `EventBridge` callback can run after `close()`.
  `ServiceConnection.handle` accepts a changed tunnel record even when closed
  (`Core/ServiceConnection.swift:10–14,109–118,240–248`). `update` matches
  only the UUID and saves the entire old record, including its old client ID.
  Reject events from replaced connections and merge only renewal fields.
* **Same pairing, reversed delivery.** `AppModel.receiveAccess` and the
  socket handler both replace the saved renewal without comparing expiry.
  A delayed push can shorten the usable lifetime even when both messages
  are valid. Use one ordering rule for the same endpoint and pairing; cover
  equal and unknown expiries separately (`ServerStore.swift:17–18`).
  Check save failures too: these paths ignore the error that initial pairing
  surfaces, so a restart can undo an apparently successful refresh.
* **Pairing lifetime.** `Core/Pairer.swift:33–72` captures `Box` in transport
  closures. The box strongly owns `Pairing`, whose Rust object owns the
  transport (`client.rs:1040–1050`). The weak transport field does not break
  this other cycle. Clear the pairing reference on completion under the box
  lock; verify release after both successful and refused exchanges.

### 4. The first background timer can end the second interval

`AppModel.phaseChanged` deactivates all machines. Each `deactivate()` starts
an untracked 25-second task (`ServiceConnection.swift:76–104`). Activation
ends the system background task but leaves the sleeper alive. At 25 seconds
in the schedule above, `!active` is true again, so the first sleeper detaches
the second interval's socket after only five seconds. Tie both expiration
and sleep callbacks to the interval that created them; test actual iOS
expiration separately from the app's timer.

### 5. Tunnel setup and the live listener can disagree

`src/remote_cli.rs:196–255` writes the manifest and loopback settings, then
prints the private tunnel creation, port and automation commands. It does
not rebind a running listener. `Request::PairCode` asks for the configured
address but returns the actual port (`canvas-agents/src/service/mod.rs:1226–1247`);
`canvas-host/src/server.rs:837–841` reuses an existing listener. The desktop
instructions use that port. `phone_qr` instead calls `tunnel_access::issue`,
which derives the URL from settings, discovery or the cluster and configured
port (`canvas-agents/src/tunnel_access.rs:41–45,88–110`). With no override,
the example above can advertise 47700 while the service still uses 47600.
Detect the mismatch before issuing a QR. Preserve deliberate URL overrides;
test them separately because an external address need not encode a port.

Setup also removes the old manifest **before** creating the replacement
directory or writing the file. A later settings save can fail after the new
manifest is in place. Stage the replacement, retain the old configuration
until both writes succeed, and inject failures at each write boundary.

## What the existing tests establish

`crates/canvas-mobile/tests/end_to_end.rs:104–126,191–198` tests a real
mock WebSocket, offline input blocking and resync. Its adapter filters old
callbacks by generation and the test waits for offline before reattaching.
It cannot establish the Swift ownership guarantee in case 1. The Swift
bridge tests parse links and the terminal UI tests switch machines; neither
controls callback order. The tunnel unit tests cover configured ports and
the 12-hour renewal threshold, not a running listener changing ports.

Use the mock for launch counts and a controllable transport for ordering.
Reserve a real private tunnel and device for checking web forwarding,
background expiration and silent push delivery. A green simulator run
alone cannot establish those conditions.
