# Decisions

`DESIGN.md` Part 3 left four decisions open. This file settles them, records
what the argument was on each side, and lists the four defects the argument
uncovered — which mattered more than the decisions did. Part 3 covers the
read side, which `DESIGN.md` never described at all. Part 4 gives the
outbox a dead letter, which Part 5 used to list as open.

Everything here is implemented. The test named beside each item is the one
that fails if it is undone.

---

## Part 1 — The defects

Three of the four open decisions turned out to rest on a loop that did not
run. The decisions were sound; the machinery under them was missing.

### 1.1 The sweep could not run on a queue that had work

`sweep.tick()` was an arm of a `select!` that the claim loop only reached
when a claim came back empty. A queue with a standing backlog never swept.

What stopped: the promoter that moves `queue_scheduled` into `queue_bulk`,
which is step 1 of the sweep. **Every job enqueued with `run_at` further out
than `schedule_after` (300 s) silently never ran.** Also stopped: exhausted
rows reaching the dead letter, and `queue_dedup` shrinking.

The failure needed load to appear, which is why no test found it. The
end-to-end tests all drained their queue, so every one of them reached the
empty-claim branch.

The sweep now runs on its own task. A backend that answers `Unsupported` is
asked once and then left alone, so a backend with no sweep does not fill the
log with the same error for the life of the process.

> `the_sweep_runs_while_the_queue_is_never_empty`, which keeps a feeder
> running so no claim ever returns nothing.

### 1.2 Nothing ever started the relay

`Relay` was public, documented, tested in isolation and constructed by no
one. `Budget::control_needed` reserved a connection for it. `DESIGN.md` said
"the default wiring is in-process". There was no wiring.

A process that enqueued a bulk job inside a transaction therefore wrote a row
to `queue_outbox` that no reader ever came for.

`Tx::new` also set `max_pending: None`, and `RelayConfig::max_pending` and
`on_full` were read by no code at all. So the back-pressure that §2.4
describes — refuse the enqueue rather than grow a backlog nobody can see —
was not merely off by default, it was unreachable.

`Worker::relay()` now takes a relay and runs it. `Tx::new` starts at
`DEFAULT_MAX_PENDING`; `Tx::unbounded` is the opt-out.

> `a_worker_relay_delivers_what_a_transaction_left_behind`.

### 1.3 Archive partitions stopped two days after boot

`ensure_archive_partitions(pool, 2)` ran once, in `migrate`. Its own doc
comment said "call it at boot and on a timer". There was no timer.

With `archive` on, day three has no partition to insert into. The archiving
`Settle::Done` then fails; the error is not transient, so `settle_with_retries`
gives up without deleting the row; the lease expires and the job runs again.
A retention detail becomes duplicate execution across the whole queue.

The sweep now carries the partitions forward and drops the ones past
retention. Only the `Bulk` table does it, so two queues on one database do not
fight over the same partitions.

Doing it from every worker exposed a second problem: `CREATE TABLE IF NOT
EXISTS` is not atomic against another session running the same statement.
Both see the table missing, both create it, and the loser gets a
duplicate-object error instead of the silence `IF NOT EXISTS` implies. That
is the normal outcome on a fleet, so `42P07` and `23505` are now not errors
here. The workspace's own Postgres suite reproduced this immediately: eight
tests calling `migrate` at once failed seven times.

> `the_sweep_carries_the_archive_partitions_forward`,
> `a_finished_job_is_archived_by_default`.

### 1.4 Two smaller ones

**The claim was raced against the stop signal.** Dropping a claim future does
not undo it: the `UPDATE ... RETURNING` commits on the server, and the rows
come back to nobody — an attempt spent, a lease token no process has seen,
invisible until it expires. The claim is now awaited to completion. The cost
is one round trip of shutdown latency.

**A failed heartbeat was reported and ignored.** The job kept running past a
lease another worker was entitled to claim, so two workers ran the same body
with neither aware of the other. `LeaseRef::expires_at` was read by nothing.
The worker now stops at the expiry it was given, aborts the body and settles
nothing — what it already did for a lease it was told it had lost.

> `a_job_whose_lease_expires_is_abandoned_and_not_settled`.

---

## Part 2 — The four decisions

### 2.1 `Uniqueness::UntilStart` — removed

Hold the key while the job waits, release it when a worker picks the job up.

| Keep | Remove |
| --- | --- |
| The only spelling of "collapse the backlog, let a retry coexist" | It cannot be re-acquired: a job that is picked up and fails holds no key for its whole backoff, hours on the default schedule |
| Two lines of implementation, already written | It bought no portability — it needs the same unbounded key store `UntilSuccess` needs |
| The boot gate makes the limitation loud | `Registry::check` fails the whole process, so one such job blocks a migration rather than staying behind |
| | Zero test coverage: `grep UntilStart` found nothing outside the source |

**Removed.** The deciding evidence was the field, not the code. River made
the pending states non-removable from a unique specification (PR #590) and
Oban warns at compile time on the partial state lists that expressed the same
idea — both because duplicates land in the gaps between states. Of the four
systems that still ship it, all four document advice against using it.

The case it served is a periodic tick that must not pile up. That belongs to
whatever schedules the tick, which can ask "is a live copy present" in one
query, on any backend.

`Window(Duration)` is the portable spelling. `UntilSuccess` is the
Postgres-grade one.

### 2.2 Relay placement — in-process, and now actually wired

| In the worker | Its own process |
| --- | --- |
| No second deployable, which is the entire premise for an app on one Postgres | It dies with the most frequently restarted process |
| `FOR UPDATE SKIP LOCKED` plus a lease makes N relays safe with no leader election | A worker fleet is sized by job runtime, not relay throughput |
| `Budget` already reserves its connection, so it cannot starve a job | A window with no worker leaves the outbox unread and nothing says so |

**In-process stays the default.** The usual price of that choice is
coordination: Oban runs the same kind of loop inside the app and pays for it
with a leader election, a 30 s lease and a documented failure mode when
leadership cannot transfer. This design does not need any of it, because the
outbox claim already takes rows with `SKIP LOCKED` under a lease. Rails ships
the opposite default — `solid_queue` forks a separate dispatcher — but it also
ships `SOLID_QUEUE_IN_PUMA` for small apps, which is this case.

Two things were changed rather than left as written:

- The relay outlives the jobs. A job finishing inside the shutdown grace can
  still enqueue bulk work, so the relay is stopped last and then drains.
  `RelayConfig::drain` bounds that.
- `Tx::new` defaults to a limit. An unbounded outbox is not the safer
  default: when the backend is unreachable the table grows at the rate the
  application writes, silently, and the outage is found when the disk fills.

~~**Open, and the one fact that settles it:** whether worker replicas can reach
zero while the web tier serves.~~ **Settled** (Part 8): the relay runs in
every process that holds a queue, the web process included, and
`Budget::for_relay` is the constructor for a process that runs no worker.

### 2.3 Archive — on by default, seven days

| Off | On |
| --- | --- |
| The live table staying small is what keeps the claim fast | The write is one statement: `WITH gone AS (DELETE … RETURNING) INSERT …` — same transaction, same commit, no extra round trip |
| Extra WAL on the lane whose stated constraint is write churn | `queue_archive` carries no index at all, so there is no index maintenance, and nothing is ever deleted from it so autovacuum never visits |
| 24 hours answers almost no real question | Partition-per-day means retention costs one `DROP TABLE` |
| | Nobody turns a history on before the incident that needs it |

**On, at seven days.** The field is unanimous on the default: River keeps
completed jobs 24 h, `solid_queue` 1 day, Oban's own installer writes 1 day,
GoodJob 14. Seven rather than one: a job that fails quietly on a Friday
evening is asked about on Monday, and a one-day window has already dropped
the answer.

GoodJob is the precedent worth copying exactly — it flipped this default to
on **in the same release** that made cleanup automatic. Which is why §1.3 had
to be fixed before this decision could be taken at all.

**Recorded limitation:** the archive stores *settles*, not *executions*. A job
that ran, had its effect, then lost its lease and was retried leaves one row,
not two. Under at-least-once delivery it is a lower bound on what ran, never a
count of it. That is in the `PgConfig::archive` doc comment, because the wrong
reading — "no row means it did not run" — is exactly the reading someone
reaches for during the incident the archive exists for.

### 2.4 `max_claim_batch` — 64, and it was never the lever

The brief asked whether 1000 is the right number. It was not a number that
did anything: `worker.rs` already claims `free.min(min(max_claim_batch,
concurrency))`, so with the default concurrency of 8 the effective batch is 8.
The declared 1000 was unreachable through `Worker`.

It still mattered as a published capability, because a caller driving the
backend directly gets what it declares. One claim writes one `available_at`
for the whole batch, so every row in it shares a deadline: a batch larger than
the caller can start inside one lease expires while it is still held, with an
attempt already spent on each row.

**Set to 64 and moved to `PgConfig`.** The field's range is 1 to about 50 —
River fetches exactly its free slots and says in a comment that it chose
latency over prefetch throughput; Oban demands only what it can run;
`solid_queue` claims its available capacity; SQS caps a receive at 10.

**Not done, deliberately:** the suggestion to validate `concurrency × job
duration` against the lease in `WorkerConfig::check`. Job duration is not
knowable at boot, and because the batch is already bounded by free permits
there is no queued remainder to go stale. The check would reject
configurations that work.

---

## Part 3 — The screens

`DESIGN.md` never said how an operator sees the queue, and `Backend` has no
method that reads. That was deliberate — the contract is written against
SQS, which cannot list its own messages — but it left the queue with no way
to answer "what is waiting", "what is running", "what gave up".

### 3.1 A separate trait, not more of `Backend`

`Inspect` and `DynInspect` sit beside `Backend` and `DynBackend`. An adapter
that can serve the screens implements it; one that cannot simply does not,
and the application holds `Option<Arc<dyn DynInspect>>`. A backend that
cannot answer gives no panel rather than a panel that lies, and the question
is settled at boot.

Putting `list` in `Backend` would make every adapter answer a question the
weakest one has no way to answer, which is the one rule this crate has.

### 3.2 Four states, derived and not stored

There is no `state` column and adding one is the mistake the schema exists
to avoid. A state is a predicate over the two columns the claim already
maintains:

| View | `available_at` | `lease_token` | `attempts` |
| --- | --- | --- | --- |
| Ready | past | — | under the limit |
| Running | future | set | — |
| Retrying | future | null | above zero |
| Scheduled | future | null | zero |

Two processes serving these screens always agree, because both read the same
rows. Nothing caches and nothing is session state, so a panel mounted in
three replicas behind a load balancer needs no sticky sessions.

The memory backend computes the same four from different columns. A case
that passes on one adapter and fails on the other is the reason both are
tested.

### 3.3 Two things were not in the datastore

**The worker name was thrown away.** `ClaimRequest::worker` was documented
as "a name for the claiming process, for the admin screens" and no backend
stored it. Without it a worker roster has to be its own table with its own
heartbeat, which is a second kind of state that can disagree with the first.
It is now `claimed_by` and `claimed_at` on the job row, written by the claim,
which was already an `UPDATE` of that row. No index: the running screen reads
the right edge of the claim index, and a partial index would add a write to
every claim and every settle to speed up a button a person presses.

**A dead row could not be rebuilt.** `queue_dead` stored no `max_attempts`
and no `unique_key`. A dead letter you cannot requeue is a log line with
extra steps.

### 3.4 What the buttons refuse

`run_now` and `discard` refuse a job a worker is holding. Clearing a live
lease is how two workers come to run one job, which is the thing the lease
exists to stop. An *expired* lease still carries the dead worker's token —
expiry is `available_at` passing, not an event anybody runs — so an orphaned
job can still be pushed along, which is the case the button exists for.

`run_now` does not reset `attempts`. The retry budget is the operator's to
spend and an impatient click should not buy another one.

`requeue` is two statements in one transaction and not one CTE: the delete
must not happen when the insert does not. A unique key the live table still
holds makes the insert do nothing, and the corpse stays, because it is the
only record of why that one died.

### 3.5 The graph, which §2.3 made possible

The panel used to say "no graph: this queue deletes the row when the job
succeeds, so the history that graph needs does not exist". With §2.3's
seven-day archive partitioned on `finished_at` it is one aggregate per
partition, and the range prunes to the days it touches.

`Inspect::finished` reads it and the History tab draws it: twenty-four
hourly bars, a per-kind table under them. The tab is absent when
`has_history` is false, and the route is refused as well — a pasted URL is
how somebody reaches a screen the tab was hiding. A chart of zeroes reads
like an outage, so a queue that keeps nothing shows no chart.

The bucket is **epoch arithmetic, not `date_trunc`**. `date_trunc`
truncates in the session's time zone, so the same query over the same rows
returns different buckets depending on a setting the caller cannot see, and
the axis the caller drew will not line up with them. Both ends floor
`epoch / width * width` instead, which is the same number in every session.

The axis is generated and then filled. An hour with nothing finished has no
row, and a chart that simply omits it reads as a quieter day than it was.

It counts **settles, not executions**, for the reason §2.3 records — and the
screen says so in a line under the chart, because the wrong reading is the
one somebody reaches for during the incident the history exists for.

---

## Part 4 — The outbox dead letter

`tick` deferred the whole batch on any error and never capped attempts. So
one row the backend will never accept — a payload over an SQS limit — held
back the 500 rows batched with it on every tick, and then the table. The
outbox had no way out for a row and no budget for one.

### 4.1 Each row has its own outcome

A batch the backend refuses is split, and the relay pushes each row alone.
`push` returns one error for the whole batch, and the error does not say
which row caused it. A push per row finds out, and lets every other row
through. Rows the batch already wrote are written again; at-least-once
allows that. The split costs one round trip per row, once, on the tick
that meets the bad row.

| The backend answers | The relay |
| --- | --- |
| accepted, or a duplicate | deletes the row |
| `Rejected` | buries the row at once |
| `Other` | defers the row on its own backoff, buries it at `max_attempts` |
| `Unavailable` | releases the row and every row after it |

`BackendError::Rejected` already meant "retrying the same call cannot
help", so the distinction needed no new variant. A row that gets it does
not wait for the cap.

### 4.2 An outage spends no attempt

The fetch spends an attempt on each row, as the claim does for a job. A
relay that dies holding a row has then still spent it, so a row that
crashes the relay cannot loop for ever: the next tick finds it past the cap
and buries it unpushed.

`Unavailable` is not the row's fault. `Outbox::release` gives the attempt
back, which is what `Settle::Release` does for a job. Without it an hour of
downtime moves the whole outbox into its dead letter, and the cap would
measure the outage instead of the row.

Only an outage slows the relay. A row that fails on its own waits on its
own backoff, so the next tick runs at once for everything else.

`max_attempts` defaults to 25: about ten minutes on the default backoff.

### 4.3 Its own table, not `queue_dead`

`queue_outbox_dead` is a second dead letter, and `OutboxInspect` reads it
with the four calls `Inspect` has for jobs — `dead`, `dead_one`, `requeue`,
`forget` — over the same `DeadRow`.

| Reuse `queue_dead` | Its own table |
| --- | --- |
| One screen, one table | A row here never reached the backend. A requeue must put it back in the outbox, not on a queue the backend may not even own |
| | `queue_dead` cannot rebuild the job: it has no `run_at` and no `uniqueness` |
| | `queue_dead` already mixes two lanes (Part 5); a third source makes it worse |

**Its own table.** The requeue is one CTE, where the job requeue is two
statements. The job requeue can meet a live unique key and must then keep
the corpse; `queue_outbox` has no unique index, so its insert always
writes.

`OutboxInspect` is a separate trait from `Outbox` so a panel can hold
`Arc<dyn DynOutboxInspect>`, as it holds `DynInspect`. Unlike `Inspect`,
every outbox store can serve it, because the outbox is always a table the
application owns.

The memory crate now has `MemoryOutbox`, so the outbox suite in
`brocanth-queue-conformance` runs against both stores.

> `one poisoned row does not block its batch`,
> `a row that keeps failing reaches the dead letter at the cap`,
> `an outage spends no attempt`,
> `a row that is never settled is not fetched for ever`,
> `a dead row can be requeued` — the outbox suite, on memory and Postgres.

### 4.4 The screen

`JobsPanel` has an Outbox tab over `DynOutboxInspect`: the Dead screen's
template over the other table, with Retry (`requeue`) and Delete
(`forget`). Each button is a POST with `dp-post` and `dp-swap="delete"`,
under the same policy as the other buttons. There is no Run now: a row
here is not a job yet, so the only way forward is the relay.

The tab is there only when the panel has an outbox, and the route is
refused without one, for the reason §3.5 gives for History. A
`brocanth-jobs` queue has an outbox on Postgres and none in memory, so
`JobsPanel::for_queue` and `JobsPanel::late` find it on the queue.
`JobsPanel::new` takes no outbox; `JobsPanel::with_outbox` takes one,
for an application on `brocanth-queue` alone. The generated project
mounts `JobsPanel::late`, so it gets the tab with no change to its code.

> `the outbox dead letter has a screen`,
> `the outbox buttons need staff` — `brocanth-jobs` `tests/panel.rs`, on
> memory (no tab, a 404) and Postgres.

### 4.5 A backend can name the row it refused

SQS `SendMessageBatch` answers per entry: it writes the good messages and
lists the bad ones. Before this, an adapter had no way to say that, so it
had to fail the whole batch, and the relay then pushed each row again
alone (§4.1). That is one round trip per row to learn what the backend had
already said.

`Pushed::Rejected(BackendError)` is the answer for one row. The relay
reads it from the batch's answer and does not split:

| The row's answer | The relay |
| --- | --- |
| `Enqueued` or `Duplicate` | deletes the row with the rest of the batch |
| `Rejected(Rejected(_))` | buries the row at once |
| `Rejected(Other(_))`, or any other error | defers the row on its own backoff, buries it at `max_attempts` |
| `Rejected(Unavailable(_))` | releases the row with no attempt spent, and backs the relay off (§4.2) |

It carries a `BackendError` and not a new type, so the §4.1 table holds
for one row as for a batch, and one function settles both. SQS maps onto
it: `SenderFault` true is `Rejected`, false is `Other`.
`BackendError` now derives `Clone`, `PartialEq` and `Eq`, because
`Pushed` does.

The split stays. A backend that refuses a whole batch with `Err` does not
say which row, and the split is still how the relay finds it. The split
also reads `Pushed::Rejected` in a one-row answer.

Only `Backend::push` answers `Rejected`. The two enqueue calls of one job
(`Enqueue`, and `brocanth-jobs` `Queue`) turn it into an error, so their
callers never see it. `TxEnqueue` never returns it. The memory and
Postgres backends do not return it: a batch there succeeds or fails
whole.

`Pushed` stays exhaustive. A new variant breaks a `match` outside the
workspace; inside it, the compiler found each one (`count` in the relay,
and `send` in `brocanth-jobs`). An exhaustive match is what makes a
caller decide what a refused row means.

> `a_row_the_backend_names_is_buried_alone_with_no_split`,
> `a_row_named_with_a_retryable_error_spends_its_attempts_to_the_dead_letter`,
> `a_row_named_unavailable_spends_no_attempt`,
> `a_rejected_row_is_split_out_of_its_batch` — the relay's unit tests in
> `src/outbox.rs`.

---

## Part 5 — What is still open

- ~~**Where the relay lives when no worker runs.**~~ **Settled** (owner,
  2026-12-30: the bulk queue may need a backend other than the
  application's own Postgres, so not D). Part 8 records option A: a relay
  in every process that holds a queue, with an idle poll that slows down,
  and the outbox's backlog in the stats.
- ~~**A backend cannot reject one row of a batch.**~~ **Settled** (§4.5).
  `Pushed::Rejected(BackendError)` names the refused row; the split is the
  fallback for a backend that refuses the whole batch.
- ~~**The outbox dead letter has no screen.**~~ **Settled** (§4.4).
  `JobsPanel` mounts `DynOutboxInspect` as an Outbox tab.
- ~~**`max_claim_batch = 64` is still a guess**~~ **Settled** (2026-12-29,
  measured below): keep 64. The
  measurement that would settle it is p99 claim latency and WAL bytes per
  claimed row against batch size and concurrent claimers. A pgbench script
  over the claim CTE produces it in about twenty minutes.

  *How to settle it.* Run `bash scripts/bench-claim.sh` on an idle
  machine. The script refuses to start when the 1-minute load is over 4.
  It starts its own Postgres 16, applies `schema.sql`, and reads the claim
  statement out of `fn claim` in `lib.rs`, so it measures the SQL the
  crate runs. It measures batch sizes 1 to 256 against 1 to 16 concurrent
  claimers. Each cell gives p50 and p99 claim latency, claimed rows per
  second, WAL bytes per claimed row and full-page images per row. The
  results go to `target/bench-claim/<time>/results.md`, with a CSV beside
  it. Read the table per claimer count. Find the smallest batch after
  which rows per second stops growing, and check that its p99 stays well
  under the lease. That batch is the answer. If 64 is in that range, keep
  64 and record the table here. WAL bytes per row falls while the cost of
  one claim (its commit record) spreads over more rows. Where it stops
  falling, a larger batch saves no WAL. Each cell
  starts after a checkpoint, so the WAL includes one full-page image per
  page touched; compare cells with each other, not with a live server.
  `--quick` runs four cells in a few seconds. It is a smoke check of the
  script, and its numbers do not count.

  *The result (2026-12-29, commit 14a246ad, Postgres 16.16 in Docker on
  a 12-core laptop, load 2.2 at the start).* Rows per second per batch,
  with the p99 in ms:

  | batch | 1 claimer | 4 claimers | 8 claimers | 16 claimers |
  |---:|---:|---:|---:|---:|
  | 16 | 39 425 (0.7) | 102 533 (1.1) | 83 173 (3.2) | 75 705 (16) |
  | 32 | 62 973 (0.8) | 123 579 (1.7) | 83 891 (5.9) | 85 460 (35) |
  | 64 | 95 735 (1.2) | 126 109 (3.0) | 86 395 (12) | 100 143 (66) |
  | 128 | 132 239 (1.3) | 128 678 (5.7) | 90 097 (27) | 102 502 (130) |
  | 256 | 153 016 (2.0) | 128 329 (12) | 93 651 (52) | 115 382 (257) |

  With more than one claimer, rows per second stops growing at a batch
  of 32 to 64: past 64 it gains under 3% at 4 claimers and under 5% at 8,
  while the p99 doubles with each doubling of the batch. At 64 the p99
  stays at 12 ms or less up to 8 claimers and at 66 ms with 16, three
  orders of magnitude under a lease of seconds. WAL bytes per claimed
  row stays between 950 and 1 110 at every batch size, so a larger batch
  saves no WAL. Only a single claimer keeps gaining past 64 (153 000 rows
  a second at 256), and a single claimer is not where the queue is
  under pressure. So 64 stays. 32 is the alternative: within 3% of 64's
  throughput and half its p99 at 16 claimers. Move to it only if a
  deployment shows tail latency at high claimer counts. The full table is
  in `target/bench-claim/20261229-101250/results.md` on the machine that
  ran it; run the script again to reproduce it.
- ~~**Retired job kinds are never cleaned up.**~~ **Settled** (Part 7). A
  worker moves a job of a kind it does not run to the dead letter after
  twenty-four hours with no claim.
- ~~**Where the panel lives.**~~ **Settled** (`a18c1d1`). The six
  screens in `brocanth-jobs` (a dashboard, running, retries, scheduled,
  dead, every button a POST, locked behind a policy that denies by
  default) are written against `Arc<dyn DynInspect>`. `brocanth-jobs`
  implements `Inspect` for its own store and depends on this crate, so one
  panel serves both queues. The cost was as predicted: no new transitive
  dependency, because the contract names serde, serde_json, thiserror and
  tokio. The question of how two repositories refer to each other went
  away: both crates are members of one workspace, which has a remote
  (`github.com/DHHwasRight/brocanth`), and the dependency is
  `brocanth-queue.workspace = true`.
- ~~**The dead letter is one table for two lanes.**~~ **Settled**
  (`c11a00b3`). `queue_dead.lane` records `bulk` or `transactional` for
  each dead row; a row written before the column is null and reads as
  `bulk`. The inspect queries (count, list, show, requeue, forget) filter
  on it, so a transactional queue's screens list only its own lane's rows,
  and a requeue puts a row back in the table it came from.

---

## Part 6 — One job system

Max decided on 2026-11-09 (`docs/audit/backends-jobs-cache.md`,
"Decisions" 1, 2, 4, 5): `brocanth-queue` is the engine, and
`brocanth-jobs` becomes a thin layer over it that adds cron and the admin
panel. This part is the plan, written before the code.

### 6.1 What moves where

| Piece | Before | After |
| --- | --- | --- |
| Claim, lease, heartbeat, settle, retry, dead letter | `brocanth-jobs` `store.rs`, `worker.rs` | the queue `Backend` and `Worker` |
| Postgres tables | `brocanth_jobs`, `brocanth_dead_jobs` | `queue_bulk`, `queue_scheduled`, `queue_dead` (`brocanth-queue-postgres`) |
| Memory store | none | `brocanth-queue-memory`, for tests and development only |
| LISTEN/NOTIFY | `brocanth-jobs` `listen.rs` | `brocanth_queue_postgres::wakeups`, passed to `Worker::wake_on` |
| `Inspect` | implemented by jobs over its own tables | the backend's own `Inspect`; `Queue` delegates to it |
| Transactional enqueue, outbox | queue only | `Enqueue::in_tx` in jobs writes to `queue_outbox`; every process that holds the queue runs the relay (Part 8) |
| Cron, misfire, schedule table | jobs | jobs (unchanged table `brocanth_job_schedules`; a memory copy for the memory backend) |
| Events (`JobEvents`) | jobs worker | jobs, fed by the queue `Observer` |
| Admin panel | jobs, over `DynInspect` | jobs, unchanged |

The queue core gains what the layer needs, each one small and additive:

- `WorkerConfig::extra_queues`: one worker claims from several queues, as
  a jobs worker always did.
- `Observer::on_start` and `Observer::on_settle`: the job context and the
  outcome, so jobs can emit `Started`, `Completed`, `Retrying` and
  `DeadLettered` with an id.
- `Worker::drain`: a stop signal that carries the grace and returns a
  report of what finished and what went back. A jobs caller chooses the
  grace when it stops, not when it starts.
- `Registry::try_add` with `Entry::custom`: a registry entry with its own
  runner. Jobs adds its timeout, its panic backtrace and its decoding
  error there, without a second `Job` trait in the queue.
- `FailureKind::TimedOut`.

### 6.2 What the public jobs API keeps

Kept, same spelling: `Job` (`NAME`, `QUEUE`, `MAX_ATTEMPTS`, `BACKOFF`,
`unique_key`, `perform`), `Queue::{connect, connect_lazy, from_pool,
migrate, enqueue, recurring, remove_recurring, tick_schedules, stats,
dead_jobs, requeue_dead, run_now, discard}`, the `Enqueue` builder
(`queue`, `unique`, `not_unique`, `at`, `in_`), `Worker`, `WorkerBuilder`,
`WorkerHandle` (`shutdown`, `stop`, `stop_when`, `finished`), `JobRegistry`,
`JobsPlugin`, `JobsConfig`, `JobEvent`, `JobEvents`, `Misfire`, `Cron`,
`Stats`, `QueueDepth`, `JobsPanel`.

Changed, with the reason:

- `JobId` is the queue's `JobId`, a string. A delayed Postgres job is
  `s17`, and an SQS id is not a number.
- The read side returns the queue's rows: `JobRow` for a waiting or a
  running job, `DeadRow` for a dead one, `DeadId` for its id. The jobs
  copies (`WaitingJob`, `RunningJob`, `DeadJob`) were the same columns in
  milliseconds.
- `Job::PRIORITY` and `Enqueue::priority` stay, deprecated, and do nothing. The queue
  contract has no numeric priority on purpose (`Job::QUEUE` in the queue
  crate says why). A queue per urgency is the replacement.
- `reclaim_orphans` is gone. A lease that runs out makes the job claimable
  again by itself; nothing has to reclaim it.
- `Backend` is an enum of the stores jobs runs on: `Postgres(PgPool)` and,
  behind `memory`, `Memory`.
- New: `Queue::memory()`, `Enqueue::in_tx(&mut tx)`, `Queue::ping()`.

### 6.3 Existing tables and data

`Queue::migrate` creates the queue tables, keeps `brocanth_job_schedules`
as it is, and then moves what the old tables hold, in one transaction:

- every row of `brocanth_jobs` goes to `queue_bulk` with its kind, queue,
  payload, attempts, unique key and `run_at`. A running row becomes ready
  one old lease (sixty seconds) after the move, not at once: during a
  rolling deploy its old worker may still run it.
- every row of `brocanth_dead_jobs` goes to `queue_dead`, with the failure
  kind, the message and the backtrace in `failure`.

The old tables stay, empty, so a worker of the old version still running
during a rolling deploy does not fail; the next `migrate` moves what it
wrote. Drop them by hand when no old worker is left. A unique key that
`queue_bulk` already holds is not moved twice.

A project that keeps the schema in its own migrations (`Queue::schema_sql`)
and turns `migrate` off calls `Queue::migrate_legacy` for the move. The
statements are not in `schema_sql`: they read tables that a project which
never ran the first queue does not have.

### 6.4 One database

Postgres only (2026-11-11): RLS and one database keep the framework
simple. The old second store is gone, and no second queue adapter is
planned. The in-memory store stays, for tests and development.

### 6.5 The generated project

- `jobs` keeps Postgres as the default. With `db`, it builds the queue on
  the `db` pool (`Queue::from_pool`) and has no `url` setting.
- `jobs-memory` is a child module, off by default: the queue lives in the
  process. Its manifest marks it `development_only`, the flag
  `cache-memory` has too, so `brocanth check --deploy` reports it as an
  error (`deploy/development-only`). One flag and one check serve every
  memory backend: a second flag for the same finding would let the two
  drift.
- With `admin`, the admin mounts `JobsPanel` at `/admin/jobs`.

### 6.6 What this part does not do

- The outbox dead letter screen in `JobsPanel`. Done later: §4.4.
- A cache sweep scheduled by jobs: it is the cache agent's side, and it
  only needs `Queue::recurring`.

---

## Part 7 — Retired job kinds

A deploy that removes a job type leaves its rows. Postgres filters the
claim by kind, so no worker takes them, and the sweep does not move them
because their attempts are not spent. They sit at the old end of the claim
index, so every claim on that queue scans past them, for ever.

### 7.1 Two conditions, never one

A worker moves a job to the dead letter when both hold:

- its kind is not one the worker registers, on a queue the worker claims
  from;
- it has been claimable for `unclaimed_after` with no claim: twenty-four
  hours by default.

The first alone is wrong in a rolling deploy. The old worker registers a
kind the new one dropped, and the new worker registers a kind the old one
never had. Either one would bury the other's live work. A second worker
pool on the same queue, with other kinds, is the same case. So this
process not knowing a kind proves nothing.

The second is the evidence. A worker that registers the kind claims the
oldest of it first, so a job that waits a day with no claim has no worker
that runs it. The first condition stays as a guard: a backlog of the
worker's own kinds is never buried, however old.

| Option | Why not |
| --- | --- |
| Bury what this process does not know | Kills live work in every rolling deploy |
| An explicit retire list | Safe, but a person must remember it, and the case is the deploy where nobody did |
| Skip the rows by index in the claim | The kinds are a run-time list, so no partial index fits; the rows stay for ever |

### 7.2 Where it runs

`Backend::bury_unclaimed` takes the queues, the known kinds and the grace,
and answers how many it moved. The worker calls it on its sweep timer. It
is not part of `Backend::sweep`, because the sweep runs once per queue in
`brocanth-jobs` and has no worker's kinds. Each worker runs it with its
own, also with its sweep off. It is optional: a backend answers
`Unsupported`, and the worker stops asking without a report.

On Postgres it is one statement: a `DELETE` on the claim index's old end,
then an `INSERT` into `queue_dead`. `available_at` is when a row became
claimable — run time, retry time or the end of its last lease — so one
comparison says how long it waited. A claim that holds the row when the
delete runs moves `available_at` forward, and the delete then skips it. No
schema change, so no migration.

The reason in the dead letter names the kind, the queue and the grace, and
says what to do: register the kind again and press Retry, or delete the
job. The Dead tab and its count show it, so no new counter was added.

### 7.3 The grace

Twenty-four hours, in `WorkerConfig::unclaimed_after` (and the same field
in `brocanth-jobs`). It must be longer than any rolling deploy and any
backlog the application calls normal. A day is longer than both, and a
worker pool that is down for a day is an incident a person already sees.
The cost of a long grace is small: the rows a deploy strands are a bounded
number, and they are scanned for one day, not for ever. `None` turns it
off. Zero is refused at build time: it would bury a job the moment it is
due, before its worker can claim it.

> `only a job of an unknown kind that waited past the grace is buried` —
> the conformance suite, on memory and on both Postgres tables.
> `a job of a retired kind reaches the dead letter with its reason` —
> `brocanth-queue-postgres`.
> `a job of a kind no worker runs goes to the dead letter after the grace`
> — the engine worker, on memory; and in `brocanth-jobs`, on memory and
> Postgres.

---

## Part 8 — The relay runs in every process

`Enqueue::in_tx` writes a row to `queue_outbox` in the caller's
transaction, and only a relay moves the row to the queue. Before this part,
in `brocanth-jobs` only a worker ran the relay, inside the upkeep that one
worker per process holds. A web process with `worker = false` wrote outbox
rows and moved none. With no worker anywhere — a split deploy, workers
scaled to zero, a worker Deployment that crash-loops — every such job
waited for ever. Nothing showed it: the queue depth reads only the queue
table, and the only signal was the refusal at 100,000 rows, as failed
requests.

### 8.1 The decision

Max decided on 2026-12-30: the bulk queue may need a backend other than the
application's own Postgres in the future. So the relay stays, and option A
of the proposal is built: **a relay in every process that holds a queue,
with an idle poll that slows down, and the outbox in the stats.**

| Option | Outcome | Why |
| --- | --- | --- |
| A. A relay in every process that holds a queue | **Taken** | No new deployable; works with a backend outside the database; `SKIP LOCKED` and the lease already make N relays safe |
| D. No relay: `in_tx` writes straight into `queue_bulk` in the caller's transaction | Rejected | It works only while the queue is a table in the caller's database. A second database or a non-Postgres queue needs the outbox again, and the owner keeps that door open |
| C. A relay process of its own (a third Deployment) | Rejected | A second deployable is what §2.2 rejected for an app on one Postgres. A relay Deployment scaled to zero or crash-looping is the same silent gap in a new place |
| A with an advisory lock: one relay in the fleet leads | Rejected | A leader holds `pg_try_advisory_lock` across ticks, so it pins a session connection, and a session lock fails under a transaction-mode PgBouncer. One leader is a serialisation point in front of the busiest lane (DESIGN.md §1.3). It buys no correctness: the fetch already takes rows with `FOR UPDATE SKIP LOCKED` under a lease |
| B alone. Relay in workers; `in_tx` refuses when no relay was seen | Not taken | A refusal fails a user's request because the operator stopped the workers; a heartbeat table is the second kind of state §3.3 rejected. Its visibility half (the outbox in the stats) is taken |

### 8.2 How it runs

- `Queue::relay` starts the relay of the queue in this process, or hands out
  a share of the one that runs: one relay per queue per process, however
  many workers and plugins hold the queue. The last share to stop stops the
  relay, and the relay drains (`RelayConfig::drain`, 5 s) before it ends.
- The jobs plugin (`JobsPlugin`, and the generated `src/plugins/jobs/mod.rs`)
  takes a share at `start` in every process that serves, with a worker or
  without one. `[jobs] relay` (on by default; `JobsConfig::relay`) turns it
  off for a process that never calls `in_tx`. Each `Worker` takes a share
  too, so a worker process with no plugin still relays. The relay left the
  upkeep: the upkeep token now guards only the schedule ticker and the
  sweep.
- It stops last. The plugin gives its share back in `shutdown`, after the
  HTTP drain and after the worker: a request and a job can both enqueue on
  their way out. The wait is inside what is left of the grace period.
- `Budget::for_relay` sizes a process with no worker: one control
  connection for the relay, one for the enqueues, no listener, no
  application pool. `Budget::control_needed` counts 3 for claim, heartbeat
  and settle only when the shape runs jobs. `Queue::relay` refuses a pool
  under that size.
- A command or a test does not serve, so it starts no relay. A job it
  enqueues with `in_tx` waits for the next process that serves.

### 8.3 Two relays at once

Each relay fetches with `FOR UPDATE SKIP LOCKED` and sets `available_at` to
the end of its lease (30 s) in the same statement. A second relay skips
the locked rows while the first fetch runs, and the moved `available_at`
while the lease runs. So two relays never hold one row inside the lease,
and neither waits for the other. A relay that dies holding rows strands
nothing: the lease ends, the rows come back with an attempt spent (§4.2),
and the next push is a duplicate, which at-least-once allows. Web processes
restart more often than workers, so this happens more often; a row needs
`max_attempts` (25) such deaths to reach the dead letter.

Each relay backs off on its own during an outage, up to `retry_max` (30 s),
so N processes send N probes to a backend that is down. §4.1, §4.2 and
§4.5 are unchanged: a relay settles each row on its own, an outage spends
no attempt, and a row a backend names with `Pushed::Rejected` is settled
alone.

### 8.4 The idle poll

A relay on every web replica that polled every 200 ms would send five
statements a second per replica to an empty table. So the wait grows:

- after a tick that moved nothing, the relay waits `RelayConfig::idle`
  (200 ms), and each empty tick after that doubles the wait, up to
  `idle_max` (5 s);
- a new relay looks once and then starts at `idle_max`: it knows of no
  write;
- `in_tx` notifies the relay of its process (`Relay::wake_on`, a
  `tokio::sync::Notify`). The wake comes before the caller's commit, so the
  relay looks at once and then again one `idle` later, and finds the row
  then. A transaction that commits `t` after its `in_tx` is relayed within
  about `t + max(idle, t)`;
- during an outage a wake does not cut the backoff short;
- a tick that moved rows starts the next tick at once, as before.

An idle process costs one statement every five seconds. A job written by
another process (a command, a process with `relay = false`) waits at most
`idle_max` for some relay to look. No `LISTEN` connection: the wake is in
the process, and it costs nothing.

### 8.5 Visibility

`OutboxInspect::backlog` returns the pending count and the age of the
oldest row; Postgres reads both in one statement, the age as `now() -
min(enqueued_at)`, so the database's clock dates the row. It shows in:

- `Queue::stats`: `outbox_pending` and `outbox_oldest_age` (not in
  `Stats::total`: the rows are not on the queue);
- the jobs panel's dashboard: "Outbox: N waiting for the relay; oldest: …",
  also over the wire to a standalone backoffice (`JobsOverview::outbox`, a
  field an older application leaves out);
- `/metrics` with `observability-metrics`:
  `brocanth_jobs_outbox_pending` and
  `brocanth_jobs_outbox_oldest_age_seconds`.

An age that grows means that no process relays. It is visible in seconds,
long before the 100,000-row refusal.

### 8.6 What it does not fix

A serverless runtime that gives a process CPU only during a request runs
no background task, so no relay. Such a deploy still needs a process that
serves, or D, which the owner ruled out.

> `an_empty_outbox_is_polled_less_and_less_and_a_wake_resets_the_pace`,
> `a_wake_before_the_commit_finds_the_row_one_idle_later`,
> `an_outage_keeps_its_backoff_through_wakes` — the relay's unit tests, on
> Tokio's paused clock.
> `two relays never hold one row`, `the backlog counts what waits` — the
> outbox suite, on memory and Postgres.
> `a_web_process_with_no_worker_moves_what_in_tx_wrote`,
> `two_processes_relaying_at_once_move_each_job_once`,
> `in_tx_wakes_the_relay_of_its_process`,
> `stats_count_the_outbox_and_date_its_oldest_row` — `brocanth-jobs`, on
> Postgres.

---

## Verified

```
cargo test --workspace                      58 passed, 0 failed
cargo clippy --workspace --all-targets      clean under -D warnings
cargo fmt --all --check                     clean

(15 of those are the Postgres suite, which returns early with no
server. With one, they run for real:)

PostgreSQL 16, BROCANTH_QUEUE_REQUIRE_POSTGRES=1
  cargo test -p brocanth-queue-postgres     15 passed, 0 failed, three runs

conformance: memory    — 19 passed, 0 failed, 2 skipped   (unbounded)
conformance: adversary — 19 passed, 0 failed, 2 skipped
conformance: memory    — 19 passed, 0 failed, 2 skipped   (sqs_shaped)
conformance: postgres  — 19 passed, 0 failed, 2 skipped   (queue_bulk)
conformance: postgres  — 19 passed, 0 failed, 2 skipped   (queue_tx)
```

The two skips are the payload-limit and delay-ceiling cases. Postgres
declares neither limit, so the cases gate off rather than passing silently.

After Part 4:

```
cargo test -p brocanth-queue -p brocanth-queue-memory \
           -p brocanth-queue-postgres -p brocanth-queue-conformance
                                            60 passed, 0 failed
cargo clippy --all-targets                  clean under -D warnings
cargo fmt --check, the four queue crates    clean

PostgreSQL 15, BROCANTH_QUEUE_REQUIRE_POSTGRES=1
  cargo test -p brocanth-queue-postgres     16 passed, 0 failed

outbox: memory    — 5 passed, 0 failed
outbox: postgres  — 5 passed, 0 failed
```

A mutation check: with the refund taken out of `PgOutbox::release`, `an
outage spends no attempt` fails on Postgres.
