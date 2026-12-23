# shellcheck shell=bash
# Shared TTL extension defaults, sourced by scripts/extend-ttls.sh and the
# `Extend Contract TTLs` workflow (.github/workflows/extend-ttls.yml) so both
# use the same values.
#
# Stellar closes a ledger roughly every 5 seconds:
#   86,400 s per day / 5 s per ledger = 17,280 ledgers per day.

LEDGERS_PER_DAY=17280

# The workflow runs weekly (every Monday at 06:00 UTC).
TTL_EXTEND_SCHEDULE_DAYS=7

# Extend by ~120 days (2,073,600 ledgers). This is far longer than the weekly
# schedule, so several consecutive missed runs still leave idle contracts
# well clear of archival, and it stays below the network's maximum entry TTL.
DEFAULT_TTL_EXTEND_DAYS=120
DEFAULT_LEDGERS_TO_EXTEND=$((DEFAULT_TTL_EXTEND_DAYS * LEDGERS_PER_DAY))

# Alert when less than ~5 days (86,400 ledgers) of TTL remain.
DEFAULT_CRITICAL_THRESHOLD_DAYS=5
DEFAULT_CRITICAL_THRESHOLD=$((DEFAULT_CRITICAL_THRESHOLD_DAYS * LEDGERS_PER_DAY))
