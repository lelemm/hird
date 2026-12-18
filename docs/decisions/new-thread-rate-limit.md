# new-thread-rate-limit

- **Status:** Proposed
- **Source:** Owner ("Não deixar selecionar no new thread um harness que o rate limit já atingiu", 2026-12-17)

**A new thread cannot be started on a provider instance whose account has reached its rate
limit.** The new-thread model picker lists such an instance with "limit reached · resets in …"
and no models; a draft never defaults to it, and Send refuses with that reason when the chosen instance, or
every ready one, is at its limit.

- *Reached* means a window that counts the whole account (no `scope`) at 100% whose reset is
  still ahead. A scoped window at 100% blocks only that model at the harness, so it does not
  block the instance here.
- The hub lists, per account, the instances that reported it (`AccountRateLimits.instances`),
  so the window can tell which instance of a target uses which account without matching on
  provider kind (invariant 4). An older hub sends none: nothing is blocked, and a
  drawn draft is not pinned (only a harness-specific setting pins it). A window forgets the
  last hub's accounts when it attaches again.
- An instance the user chose is never swapped silently: at its limit the row keeps it and
  Send is refused with the reason until another is picked. Only the default skips limited
  instances; a draft takes the default as its own as soon as it is drawn once the hub
  knows its target's limits (`RateLimitsResult.known`: the target answered since the hub
  started, its ask failed, none of its instances reports limits, or values were kept; `hirdd`
  answers only after a read still on its way, up to five seconds), and before any harness-specific setting, so its settings, images, skills and Plan never move to another
  harness.
- A schedule draft is not blocked: it runs later, when the limit may have reset.
- Open threads keep working as before; this only affects choosing where a new one starts.
