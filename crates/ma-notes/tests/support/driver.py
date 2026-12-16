"""Runs one command of the master-agent skill (focus.py, items.py or memory.py) as the differential oracle.

Usage: python3 -I -B driver.py <skill dir> <module> <args...>

Only the clock is replaced: FAKE_NOW (unix seconds) and FAKE_LOCAL_OFFSET (seconds east of UTC) freeze
datetime.datetime.now(), so two runs of the same step print and write the same bytes. Everything else is the
skill's own code, imported the way the skill imports itself.
"""
import datetime
import os
import sys

REAL = datetime.datetime


class Frozen(REAL):
    @classmethod
    def now(cls, tz=None):
        now = int(os.environ["FAKE_NOW"])
        if tz is None:
            return REAL.fromtimestamp(now + int(os.environ.get("FAKE_LOCAL_OFFSET", "0")), datetime.timezone.utc).replace(tzinfo=None)
        return REAL.fromtimestamp(now, tz)


datetime.datetime = Frozen

skill, module, *args = sys.argv[1:]
sys.path.insert(0, skill)
sys.dont_write_bytecode = True
mod = __import__(module)
try:
    mod.main(args)
except SystemExit as e:
    sys.exit(e.code)
