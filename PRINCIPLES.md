# Principles

The decisions that shape store-ntwk, with the reason for each where one was given. Judge a change by these,
and by [ntwk's](https://github.com/colinrozzi/ntwk/blob/main/PRINCIPLES.md), which they follow. When a change
makes a new decision of this kind, add it here in the same PR: what, why, what it means in practice, and where it
was decided.

What Colin decided comes first, from [docs/design.md](docs/design.md), which they read and approved on 2026-12-31. What was
decided in building the first slice, ticket t-38c35387f101, comes after.

## At least n copies, on the ntwk's members

Colin, 2026-12-30: "I don't think we keep things on its original node, I think we should distribute them around the ntwk,
because for example my computer the mac will come and go, so maybe we need a ntwk that tracks its members, so that we can
always guarentee there are at least n copies on the ntwk, maybe we start with just two."

**So:** a store ntwk's genesis says n, 2 if not said, and its members are nodes, added and removed by events. Only a member's
copy counts. Whoever puts something needn't be one.

*Colin, 2026-12-30.*

## Against failure, and simple

Colin, 2026-12-31: "robust against failure, we can evolve the system as it goes, and ultimately it can be super simple right
now, all we need is to guarantee something is replicated n times".

**So:** no defense against a member that lies, none of who holds what is hidden, and everything is kept.

*Colin, 2026-12-31.*

## A copy counts only when another node has seen it

Colin: "I don't think we should rely on a node self-reporting its reliability".

**So:** a member's word that it holds something is no copy. It's one while another member has lately asked it for some of the
bytes, and been given the right ones: a check, an event by the one who asked.

*Colin, by 2026-12-31 (docs/design.md).*

## Nobody is assigned a copy

Colin: "I don't think we should distribute based off some pre-computed address, because it introduces targets / reliance on
specific nodes".

**So:** when something has fewer than n counted copies, any member with room may take it, at random, each by itself. More than
n is fine.

*Colin, by 2026-12-31 (docs/design.md).*

---

# Decided in building

All of these: *decided in building, ticket t-38c35387f101.*

## How many copies there are is a view, not something accepted

The rules accept `store`, `member`, `remove`, `put`, `hold` and `check` events, each by whether its author was a member in what
it follows. How many copies count is worked out by whoever asks, from those, the time, and who's a member now.

**Why:** ntwk's rules are pure over ancestry: every node accepts the same. "Lately" depends on when you ask, so it can't be
among them. A check says when it was made, as its author's signed word.

**So:** two nodes may count differently for a moment, or with different settings, and the worst of it is a copy too many. A check
that says it's from more than an hour ahead is left out of the count, as a clock that's far off would have a copy counted
for as long as it is.

## A member goes by its node's key

Holds and checks are signed by the node's own key; `put`, `member` and the genesis by a person's.

**Why:** two machines of one person's are two copies, and share the person's key. ntwk-sync proves only the person,
so nodes tell each other which they are, in a frame of their own, unsigned: what comes of a node saying it's another is a
wrong check, and this isn't against that.

**So:** one store node a machine. Two on one disk would be two copies that go together, and nothing notices.

## Only what was seen is written

A check that's answered right is an event. One that isn't is a line in the log.

**Why:** a copy stops counting as time goes by, so nothing has to say that it failed; and a machine that's away for a week would
have the others write that down all week.

**So:** "who's reliable", later, is to be read from the gaps between the checks.

## A check asks for one piece, at random, and one event says many

A round with one member asks for a piece of each thing that no one has seen for a third of the time a check counts, 256 at the most,
and of those that would be next, and writes one event for the ones it was given.

**Why:** a piece shows that the member is there and has its files, at 64 KiB a thing. Asking for all of the bytes would show
more, and cost as much as copying them. One event a thing would have the ntwk grow by as much as is kept, every day; and
things put one by one would stay one by one, if each were looked at only when it had to be.

**So:** damage to a piece is found when that piece is asked for, not before. Then the member gets it again by itself.

## Chance, and first asking who's there

At each tick, every few seconds, a member takes each thing that's short with a chance of 1 in 8, one at a time; and it looks at
another's copies with a chance of 1 in 2. It doesn't take what a member it's connected to says it holds and hasn't been asked to
show yet.

**Why:** with everyone taking at once there would be as many copies as members. And after all of them were off for longer than
a check counts, nothing counts, though every copy is there: they should look before they copy.

**So:** a lost copy is made up for within about a minute of when it stops counting, and now and then there's one more than n.

## A day, a third of it, and the room there is

A check counts for a day, if a list doesn't say, and a node takes as much as there is room for, if it doesn't say. The example
list says 50 GB.

**Why:** the design leaves these to be found by running it. A laptop that sleeps at night shouldn't have its copies made again
each morning; a third leaves two more tries.

## Another app connects, as a node does

An app puts and gets bytes by connecting to where the store syncs, with the frames nodes use (`put`, `kept`, `ask`, `bytes`), and
no handshake. The keeper needs no change, and an app is told one address.

**Why:** a keeper's apps don't know of each other, and the store is one app a machine. Whoever can connect there can
read everything already, and anyone may put: a handshake would prove a key that decides nothing.

**So:** its bytes are signed for by the person whose node it is. With more than one store ntwk on that node it couldn't say which,
so then nothing is put.

## Putting is of a whole thing, with its pieces

One event has the hash, the size and the hash of each 64 KiB.

**Why:** then a piece can be checked as it arrives, and asked of different nodes, and what's held is said once a thing and not
once a piece.

**So:** an event is 1 MB at the most, so a thing is 800 MB. Something larger is more than one thing, until it needs
to be otherwise.
