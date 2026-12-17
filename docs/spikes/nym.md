# Spike: HTTP and SSE over the Nym mixnet

Private mode sends all of an app's traffic through the Nym mixnet, so that no relay or storage backend learns the user's IP address. This spike ([#3](https://github.com/slashfs/relay/issues/3)) answers one question before private mode is built: how does a slashfs client carry HTTP requests and the Server-Sent Events push stream to a relay through the Nym mixnet, and how fast is it? It compares two options:

- **Option A, the relay's own Nym client.** The relay runs a `nym-sdk` client and accepts mixnet streams. Each stream carries one HTTP/1.1 connection, served by the same router as HTTPS. The client opens streams to the relay's Nym address.
- **Option B, an exit gateway to HTTPS.** The client opens TCP and TLS to the relay's ordinary HTTPS address through `nym-smolmix`, which tunnels IP packets to an IP packet router (IPR) on an exit gateway. The relay is unchanged.

**Result: option A.** It carried every request except a 16 MiB upload, and kept a push stream open for 12 minutes, with `Last-Event-ID` resume working. Its small-request round trip is 1.21 s p50 and 1.65 s p95, close to the estimate of 1.6 s in #3. Option B has a similar p50 (1.14 s) but worse tails (2.1 s p95, 16.8 s max), and its connections and its tunnel failed again and again, and its push stream died after 4 to 9 minutes in all three tries. Neither option is fast for blobs: a 4 MiB read takes 36 to 53 s at default settings. The decision is recorded in [ADR 0005](../adr/0005-private-mode-uses-the-relays-own-nym-client.md).

The throwaway code is on the branch [`spike/nym-mixnet`](https://github.com/slashfs/relay/tree/spike/nym-mixnet), in `spikes/nym/`. It is not merged.

## Setup

| | |
|---|---|
| Date | 17 December 2026 |
| Machine | AWS EC2 in ap-southeast-1 (Singapore), arm64, 8 vCPUs, 30 GiB RAM. Client and relay ran on the same machine, each with its own Nym client and gateway. |
| Network | Nym mainnet, the SDK's default network details. The Nym API listed 649 gateways, 634 usable. |
| Crates | `nym-sdk` 3.0.1, `nym-smolmix` 3.0.1, `nym-client-core` 3.0.1, `hyper` 1.13.1, `hyper-util` 0.1.22, `axum` 0.8, `tokio` 1.54.1, `rustls` 0.23.48 with `ring`, `rcgen` 0.13. Version 4.0.0 of the Nym crates came out on 13 December and was skipped, because this repo's Cargo config holds back crates younger than 7 days. |
| Toolchain | rustc 1.100.1 |
| Bandwidth | No zk-nym credentials. Every gateway logged "managed to claim testnet bandwidth", so clients ran on free bandwidth. If gateways start to require paid tickets, every client and every relay needs them. |
| Toy relay | `/ping` (4-byte body), `GET /blob/{len}` and `PUT /blob` (checked byte for byte and by BLAKE3), `POST /events` and `GET /events` (SSE with `Last-Event-ID` replay and a keepalive comment every 15 s), `GET /wait/{after}` (a long poll for option B, see below). |

The machine accepts no inbound connections except SSH, so option B's relay address was a Cloudflare quick tunnel (`*.trycloudflare.com`, port 443, TLS ending at Cloudflare) in front of the toy relay. Quick tunnels don't carry SSE. To measure option B anyway:

- **Push latency** uses a long poll: the subscriber holds `GET /wait/{after}`, the poster posts, and the time runs from the post until the held response arrives. Over an open TCP stream an SSE event takes the same path as this response.
- **Stream lifetime and resume** use Wikimedia's public SSE service, `stream.wikimedia.org/v2/stream/…`, over the same tunnel. It honours `Last-Event-ID`.

The internet baseline goes direct to the same Cloudflare address, so it crosses the same Cloudflare hop as option B. Option A needs no public address.

## Answers

### Do both options carry requests and 4 MiB and 16 MiB bodies without writing to disk?

| | 4 MiB read | 4 MiB write | 16 MiB read | 16 MiB write |
|---|---|---|---|---|
| A | yes, 53 s | yes, 63 s | yes, 219 s | **failed** after about 4 min |
| B | yes, 36 s and 47 s | **failed** twice | not reached | not reached |

Option A failed the 16 MiB write in both runs with the stream error "peer unresponsive: keepalive pings unanswered". `nym-sdk` streams send a keepalive ping after 60 s without inbound data and fail after 3 unanswered pings. During a long upload nothing else comes back, and the pings went unanswered. Any upload over the mixnet that lasts about 4 minutes or more fails this way. Option B's 4 MiB writes failed with "peer closed connection without sending TLS close_notify": the TCP connection through the IPR closed mid-upload. The test stops at the first failure, so option B's 16 MiB transfers never ran.

**Disk.** `strace -e trace=openat,creat,rename,renameat2,mkdirat,unlinkat` of an option A client run and an option B client run found no file opened for writing, created, renamed or removed, outside `/dev`, `/proc` and `/sys`. Both clients use the SDK's ephemeral storage and keep everything in memory.

The relay is option A's only side that writes. It was not traced; what it writes was read from its storage directory after each run, and depends on the storage it uses:

- **The SDK's default on-disk storage** (`MixnetClientBuilder::new_with_default_storage`) keeps 5 key files and 3 SQLite databases: credentials, gateway registrations, and a persistent store of reply SURBs (single-use reply blocks, which let the relay answer a client without learning its address). This relay was unusable from its first start: the first request took 109 s, and 5 requests had a p50 of 35 s. After a restart the SDK logged that the reply SURB store was "inconsistent" and that it had "not enough reply SURBs", and no request completed. An ephemeral relay on the same gateway answered in 1.03 s p50, so the gateway was not the cause.
- **Keys alone** (on-disk keys, gateway registrations in memory): after each restart the client registered with its gateway again, rewrote the key files and got a new address, even with the same gateway requested.
- **Keys and gateway registrations** (`OnDiskKeys` and `OnDiskGatewaysDetails`, reply SURBs and credentials in memory): 5 key files and one 53 KiB SQLite file. The address stayed the same across 6 restarts. This is the setup used for every option A number below.

### Does a push stream stay open for 10 minutes, and does `Last-Event-ID` resume work?

| | Stream lifetime | Resume with `Last-Event-ID` |
|---|---|---|
| A | 732 s, still open at the end. 21 of 21 events arrived. | The test dropped the stream and posted 3 events, then reconnected. The relay replayed exactly the 3 missed events, in order: `[29, 30, 31]`. Reconnect to backlog took 2.9 s. |
| B | Ended at 517 s, 478 s and 245 s in three tries. Twice the stream went silent for 120 s and the tunnel then failed to open any new TCP connection in 3 tries of 120 s each. Once the connection closed. | After the 245 s drop and a 30 s wait, the reconnected stream started 0.4 s after the last event seen, so the gap was replayed. Reconnect took 5.6 s. |
| Direct | 660 s to the same Wikimedia stream, still open. Longest gap between events 0.9 s. | First resumed event 25 ms after the last one seen. |

Resume works the same way over both options, because both carry the HTTP request unchanged. Option B can't keep a push stream open for 10 minutes. Option A can.

On option A the relay can't tell when a client has gone: `nym-sdk` streams have no close message, and only the dialer (the client) pings. After the concurrency tests the relay still counted 390 open connections and 192 SSE subscribers, minutes after every client had exited. Each SSE subscriber among them keeps writing a keepalive every 15 s until the SDK reaps the stream. The SDK's documented idle timeout is 30 minutes.

### How fast is each option?

All times are milliseconds unless marked otherwise. "Setup" is starting the client's Nym client or tunnel. "Connect" is opening a stream (A) or TCP and TLS (B).

| | Direct HTTPS (Cloudflare) | A | B |
|---|---|---|---|
| Setup | none | 1.9 to 5.6 s | 4.5 to 7.7 s |
| Connect, typical | 7 | 1.7 to 3.3 s | 2.9 to 5.4 s |
| Connect, worst seen | 8 | 36 s | 21 s, and timeouts |
| Small request round trip, n=100 | p50 16, p95 30 | p50 1210, p95 1653, max 2906 | p50 1141, p95 2103, max 16758 |
| Push latency, n=100 | long poll: p50 205, p95 292. SSE on loopback: under 1 ms. | SSE: p50 1182, p95 2360, max 7021 | long poll: p50 995, p95 1260, max 1762 |
| 4 MiB read, time to first byte | 232 | 53.3 s | 1.8 to 2.1 s |
| 4 MiB read, total | 241 (16.5 MiB/s) | 53.3 s (0.075 MiB/s) | 35.6 s (0.112 MiB/s) and 46.6 s (0.086 MiB/s) |
| 16 MiB read, total | 258 (61.9 MiB/s) | 219 s (0.073 MiB/s) | not reached |
| 4 MiB write | 80 | 62.5 s (0.064 MiB/s) | failed |
| 16 MiB write | 238 | failed | not reached |

To separate the mixnet from HTTP, the spike's `probe` command timed a raw `nym-sdk` stream echo between two local clients: p50 1008 ms and p95 1411 ms over 20 round trips, with 2.6 s to open the stream. A message sent by a client to itself took p50 604 ms and p95 814 ms. HTTP adds about 200 ms at p50 to the mixnet's own round trip (1210 ms against 1008 ms).

Push latency is measured from the start of the post on one client to the event arriving on a second client, each with its own Nym client. On option A it is about one round trip: half a round trip for the post to reach the relay, and half for the event to reach the second client. Option A has no like-for-like direct baseline, because the quick tunnel doesn't carry SSE and loopback has no network in between.

**Why blobs are slow.** A Nym client sends packets at Poisson-distributed intervals, 20 ms on average by default (`message_sending_average_delay`), and each regular Sphinx packet carries 2 KiB. That allows about 100 KiB/s (0.098 MiB/s), and both options measured 0.064 to 0.112 MiB/s. On option A, time to first byte equals the total time, because a `MixnetStream` turns each write into one mixnet message, and hyper writes a 4 MiB response in one write. Two variations, each one run:

- **Writes capped at 16 KiB on both sides.** Time to first byte fell to 2.1 s for 4 MiB and 1.6 s for 16 MiB, but totals rose to 132.7 s (0.030 MiB/s) and 308.5 s (0.052 MiB/s). The 16 MiB write still failed on the keepalive.
- **The Poisson send delay at 5 ms on both sides.** Round trip p50 844 ms and p95 1240 ms (n=30). 4 MiB read 44.7 s (0.089 MiB/s), 4 MiB write 17.1 s (0.234 MiB/s), 16 MiB read 99.6 s (0.161 MiB/s), 16 MiB write 66.3 s (0.241 MiB/s), the only 16 MiB write that succeeded. At 2 ms the client's connection to its gateway closed and the first request never finished. The send delay sets the rate at which a client emits packets, real or cover, so changing it changes what an observer of the client's link to its gateway sees. It needs a deliberate choice before private mode uses it.

### How many concurrent requests and streams does one relay-side Nym client handle, and what limits message size?

One relay-side Nym client and one client-side Nym client, at default settings:

| k | A: k new streams with 1 request each | A: k SSE streams, 1 event fanned out | B: k new TCP and TLS connections with 1 request each |
|---|---|---|---|
| 8 | all ok, 3.4 s wall | all 8 delivered, p50 1.4 s, p95 1.6 s | all ok, 4.9 s wall. In another run all 8 timed out 3 times in a row. |
| 16 | not measured | not measured | all ok after 4 TLS handshake failures were retried, 16.4 s wall |
| 32 | all ok, 6.1 s wall, p50 4.7 s | all 32 delivered, p50 1.6 s, p95 1.9 s | not measured |
| 64 | all ok, 9.2 s wall, p50 7.3 s, p95 8.7 s | all 64 delivered, p50 1.9 s, p95 2.4 s | not measured |
| 128 | all ok, 17.0 s wall, p50 12.7 s, p95 16.6 s. One stream open in the 64 or 128 run was retried. | all 128 delivered, p50 3.8 s, p95 5.2 s | not measured |

The direct baseline did 32 concurrent requests in 57 ms. Option A's limit is the shared send rate, not a cap on streams: open time grows with k because every stream open and every response queues behind the same Poisson send loop. The spike found no hard limit up to 128.

Message size limits found in `nym-sdk` 3.0.1:

- A regular Sphinx packet carries 2 KiB. Longer messages are split into fragments, in linked sets of up to 255. A single 16 MiB message arrived intact, so there is no small cap.
- A message that isn't complete after 30 minutes is dropped.
- Each stream buffers at most 8 MiB of out-of-order data. When that fills, the stream fails with a data-loss error.
- The relay answers over reply SURBs that the client attaches, 10 per write by default (`DEFAULT_NUMBER_OF_SURBS`). The relay asks the client for more when it runs low.

### Option A: is the relay's address stable, and what must it persist? Option B: what does the exit gateway see?

**Option A.** A Nym address has three parts: the client's identity key, its encryption key, and its gateway's identity. The address stays stable when the relay persists its key files and its gateway registration. That is 5 PEM files and `gateways_registrations.sqlite`, 53 KiB, and it held across 6 restarts. The registration holds the key shared with the gateway, so losing it changes the address. The relay doesn't need the reply SURB database or the credentials database, and keeping the SURB database broke the relay after a restart. If the relay's gateway leaves the network, the address changes. Every client then needs the new address, which in private mode comes from config, not discovery.

**Option B.** The IPR on the exit gateway forwards raw IP packets, so it sees:

- the destination IP address and port;
- the TLS ClientHello, including the SNI hostname, which rustls sends;
- the size and timing of every TLS record.

TLS 1.3 hides the rest: paths, headers, bodies and session tokens. The relay sees the exit gateway's IP address, never the user's. The spike resolved the relay's hostname with the operating system's resolver. A real client would have to resolve it through the tunnel, or be configured with an IP address, or the DNS lookup reveals the user's IP and the relay's name to the resolver. The exit gateway also chooses which ports it allows.

### Which option fits a client that fails any operation that opens a direct socket?

Both options run a Nym client, and it opens sockets of its own: the WebSocket to its gateway, and HTTPS calls to the Nym API for the network topology. Under such a check these sockets need an exception. `MixnetClientBuilder::with_connection_fd_callback` reports the file descriptor of the gateway connection, so the check can allow exactly that one. The Nym API calls are not reported this way and need their own exception.

Beyond that, option A fits. Its HTTP traffic is an in-process byte stream (`MixnetStream` implements `AsyncRead` and `AsyncWrite`), and the relay is addressed by its Nym address, so no DNS lookup is needed. Option B's TCP also runs in user space (smoltcp), but it needs the relay's IP address, and the ordinary way to get one, a DNS lookup, is a direct socket.

## Problems to solve before private mode ships

- **Long uploads fail.** An option A stream fails after about 4 minutes without inbound data. A blob upload has to finish faster than that, be split into smaller requests, or get responses during the upload.
- **Dead streams pile up on the relay.** Without a close message the relay keeps serving streams whose client has left, until the SDK reaps them. It needs its own idle limit, or the client needs to signal close.
- **Throughput is about 0.07 MiB/s.** At default settings a 4 MiB chunk takes close to a minute. Private mode needs smaller blobs or a deliberate choice of send rate.
- **First-byte latency.** One write is one mixnet message, so the relay should write large responses in pieces to get the first byte to the client sooner. Capping writes at 16 KiB lowered throughput in this spike. The right size is untested.

## How to reproduce

```sh
git clone https://github.com/slashfs/relay.git && cd relay
git switch spike/nym-mixnet
cd spikes/nym && cargo build --release
B=$PWD/target/release/nym-spike

# Option A relay: keys and gateway registration on disk, prints "nym address …"
$B serve --plain 127.0.0.1:8083 --nym-dir ./relay-keys --keys-only

# HTTPS relay for the baselines and option B: prints "tls pin …"
$B serve --tls 0.0.0.0:8443 --plain 127.0.0.1:8080
cloudflared tunnel --no-autoupdate --url http://127.0.0.1:8080   # prints the https://….trycloudflare.com host
H=<the trycloudflare host>; IP=$(getent ahostsv4 $H | head -1 | awk '{print $1}')
W=$(getent ahostsv4 stream.wikimedia.org | head -1 | awk '{print $1}')
R=<the relay's nym address>

# Raw mixnet round trips
$B probe --n 20

# Option A
$B bench --via nym --relay $R --plain --tests rtt,push,blob,conc --conc 1,8,32
$B bench --via nym --relay $R --plain --tests conc --conc 64,128
$B bench --via nym --relay $R --plain --tests soak --soak-secs 660
$B bench --via nym --relay $R --plain --write-cap 16384 --tests blob   # relay also started with --write-cap 16384
$B bench --via nym --relay $R --plain --send-delay-ms 5 --tests rtt,blob --n 30   # relay also started with --send-delay-ms 5

# Option B
$B bench --via smol --addr $IP:443 --host $H --tests rtt,poll,blob,conc --conc 1,8,16
$B bench --via smol --addr $IP:443 --host $H --tests wiki --wiki-addr $W:443 --soak-secs 660
$B bench --via smol --addr $IP:443 --host $H --tests wiki --wiki-addr $W:443 --wiki-path /v2/stream/page-create --soak-secs 660

# Direct baselines
$B bench --via direct --addr $IP:443 --host $H --tests rtt,blob,poll,conc --conc 1,8,32
$B bench --via direct --addr 127.0.0.1:8443 --pin <tls pin> --tests push,wiki --wiki-addr $W:443 --soak-secs 660

# Disk writes by a client
strace -f -qq -e trace=openat,creat,rename,renameat2,mkdirat,unlinkat -o trace.txt \
  $B bench --via nym --relay $R --plain --tests rtt --n 3
grep -E "O_WRONLY|O_RDWR|O_CREAT|rename|mkdir|unlink" trace.txt | grep -vE '"/(dev|proc|sys)/'
```

Every result line starts with `RESULT`. Set `RUST_LOG=info` to see the Nym client's own log. Run only one test at a time against a relay: the long poll and the soak tests expect to be the only ones posting events.
