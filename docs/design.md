# store-ntwk

The design. The first slice of it is built: [README.md](../README.md) says how to run it, and [PRINCIPLES.md](../PRINCIPLES.md)
what was decided in building it. pack-registry's part (3, below) is in its own repo.

## What it's for

Bytes, named by their hash, kept in at least n copies on the ntwk's members, so they can be had from whoever is
up. Colin, 2026-12-30: "I don't think we keep things on its original node, I think we should distribute them
around the ntwk, because for example my computer the mac will come and go, so maybe we need a ntwk that tracks its
members, so that we can always guarentee there are at least n copies on the ntwk, maybe we start with just two."

It's what pack-registry's release bytes need (a final release whose only copy is on the Mac can't be served,
t-e82d8c), and what git's objects would go in later (git-ntwk).

## For now: n copies, and no more

Colin, 2026-12-31: "robust against failure, we can evolve the system as it goes, and ultimately it can be super
simple right now, all we need is to guarantee something is replicated n times".

- **Members.** The ntwk's genesis names its first member nodes; members are added and removed by events. Only a
  member's copy counts.
- **Put.** Whoever has the bytes says so: an event with the hash and the size. They're kept until n members hold
  them; the one who put them is a holder too, but counts only if it's a member.
- **Hold.** A member that has the bytes, and has checked their hash, says it holds them.
- **Get.** Ask anyone who holds them; check the hash on arrival. Big ones come in pieces, as pack-registry's do.

## Two rules, from what Colin wouldn't have

**A copy counts only when another node has seen it.** Colin: "I don't think we should rely on a node self-reporting
its reliability". A member's "I hold it" counts toward n only while another member has lately asked it for some
of the bytes and been given the right ones: a check, written as an event by the one who asked. Saying so isn't
enough, and nobody is a durable kind of node by name: a machine that's often away just fails its checks more.

**Nobody is assigned a copy.** Colin: "I don't think we should distribute based off some pre-computed address,
because it introduces targets / reliance on specific nodes". When something has fewer than n counted copies, any
member with room may take it, and says so when it holds it. Each decides for itself, at random; more than n is
fine. So nothing says beforehand which nodes will have what.

## Not now

- Who's reliable, beyond the last checks: kept as the checks themselves, to be read later.
- Hiding who holds what (this is against failure, not an attacker), and encrypting what's kept.
- Dropping bytes nothing needs anymore. Everything is kept, for now.
- How often to check, how long a check counts, and how much room a member gives: settings, to be found by running it.

## First slice

1. The ntwk: members, put, hold, check, with the rule that counts copies.
2. A node's part: hold what it takes, answer checks, check others, take what's short of n.
3. pack-registry puts its release bytes in it, and the gateway gets them from it. The VPSs and the box are its first
   members.
