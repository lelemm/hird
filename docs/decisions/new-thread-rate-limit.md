# new-thread-rate-limit

- **Status:** Proposed
- **Source:** Owner ("Não deixar selecionar no new thread um harness que o rate limit já atingiu", 2026-12-17)

**A new thread cannot be started on a provider instance whose account has reached its rate
limit.** The new-thread model picker lists such an instance with "limit reached · resets in …"
and no models; a draft never defaults to it, and Send refuses it with that reason when no other
ready instance is left.

- *Reached* means a window that counts the whole account (no `scope`) at 100% whose reset is
  still ahead. A scoped window at 100% blocks only that model at the harness, so it does not
  block the instance here.
- The hub lists, per account, the instances that reported it (`AccountRateLimits.instances`),
  so the window can tell which instance of a target uses which account without matching on
  provider kind (invariant 4). An older hub sends none: nothing is blocked.
- Open threads keep working as before; this only affects choosing where a new one starts.
