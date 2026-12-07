"""Demand-loaded monthly Rust market blocks and the full-window reference adapter."""
from collections.abc import Mapping
from datetime import date, time, timedelta
from calendar import monthrange
from concurrent.futures import ThreadPoolExecutor
from decimal import Decimal
from functools import lru_cache
from .data import DAILY, LIMITS, FACTORS, daily_times
from .models import Bar, decimal


def ipc(table):
    import pyarrow as pa
    sink = pa.BufferOutputStream()
    with pa.ipc.new_stream(sink, table.schema) as writer:
        writer.write_table(table)
    return sink.getvalue().to_pybytes()


class PreparedDaily:
    def __init__(self, shared, start):
        from .native_engine import kernel_module
        def table(dataset):
            return next(value for key, value in shared.tables.items() if key[0] == dataset)
        self.core = kernel_module().DailyMarket(ipc(table(DAILY)), ipc(table(LIMITS)), ipc(table(FACTORS)), str(start))
        self._bar = lru_cache(maxsize=8192)(self._read_bar)
        self._history = lru_cache(maxsize=8192)(self._read_history)

    def __getstate__(self):
        return bytes(self.core.dump())

    def __setstate__(self, state):
        from .native_engine import kernel_module
        self.core = kernel_module().DailyMarket.restore(state)
        self._bar = lru_cache(maxsize=8192)(self._read_bar)
        self._history = lru_cache(maxsize=8192)(self._read_history)

    def extend(self, other, after):
        self.core.extend(other.core, str(after))
        self._bar.cache_clear()
        self._history.cache_clear()

    @staticmethod
    def convert(symbol, row):
        day, values = row
        o, h, l, c, volume, up, down, ratio, vwap = values
        start, end = daily_times(date.fromisoformat(day))
        return Bar(symbol, start, end, o, h, l, c, int(decimal(volume) * 100), '1d', up, down, ratio, vwap)

    def _read_bar(self, symbol, day):
        row = self.core.bar(symbol, day)
        return self.convert(symbol, row) if row else None

    def bar(self, symbol, day):
        return self._bar(symbol, str(day))

    def _read_history(self, symbol, day, include_day, count):
        return tuple(self._bar(symbol, row[0]) for row in self.core.history(symbol, day, include_day, count))

    def history(self, symbol, now, count):
        return self._history(symbol, str(now.date()), now.time() >= time(15), count)

    def validate(self, symbol, day):
        self.core.validate(symbol)

    def adjustments(self, symbols, day):
        return {s: Decimal(r) for s, r in self.core.adjustments(sorted(symbols), str(day))}


class DailyBars(Mapping):
    def __init__(self, market, symbols, day):
        self.market, self.symbols, self.day = market, symbols, day

    def __getitem__(self, symbol):
        if symbol not in self.symbols:
            raise KeyError(symbol)
        bar = self.market.bar(symbol, self.day)
        if bar is None:
            raise KeyError(symbol)
        return bar

    def __iter__(self):
        return (s for s in sorted(self.symbols) if self.market.bar(s, self.day) is not None)

    def __len__(self):
        return sum(1 for _ in self)


class MonthlyDaily:
    """Load the current month on demand; history chunks are reusable runtime cache.

    Only the small dated adjustment-factor seed is checkpointed, never quotes,
    Arrow tables, SDK clients or native market buffers.
    """
    def __init__(self, client, start, end, first_day):
        self.client, self.start, self.end = client, start, end
        self.floor = start - timedelta(days=45)
        self.chunks = {}
        self.seed = {}
        self.first_day = first_day
        self.current = None
        self.validated = set()

    def __getstate__(self):
        return {'seed': self.seed}

    def __setstate__(self, state):
        self.seed = state['seed']

    def resume_into(self, fresh):
        fresh.seed = self.seed
        for _, _, block in fresh.chunks.values():
            fresh.seed = block.core.seed_factors(fresh.seed)
        fresh.validated.clear()
        return fresh

    def ensure(self, day):
        from .shared_data import SharedDailyData
        key = day.replace(day=1)
        if key not in self.chunks:
            first = max(self.floor, key)
            # A cold start also needs recent completed bars and a factor anchor.
            if not self.chunks:
                first = max(self.floor, key - timedelta(days=45))
            last = min(self.end, key.replace(day=monthrange(key.year, key.month)[1]))
            shared = SharedDailyData(self.client)
            with ThreadPoolExecutor(max_workers=3) as pool:
                list(pool.map(lambda dataset: shared.preload(dataset, first, last), (DAILY, LIMITS, FACTORS)))
            block = PreparedDaily(shared, self.start)
            self.seed = block.core.seed_factors(self.seed)
            self.chunks[key] = (first, last, block)
        self.current = self.chunks[key][2]
        return self.current

    @property
    def core(self):
        return (self.current or self.ensure(self.first_day)).core

    def validate(self, symbol, day):
        block = self.ensure(day)
        key = (day.year, day.month, symbol)
        if key not in self.validated:
            block.core.validate(symbol)
            self.validated.add(key)

    def bar(self, symbol, day):
        return self.ensure(day).bar(symbol, day)

    def history(self, symbol, now, count):
        current = self.ensure(now.date())
        output = current.history(symbol, now, count)
        first = self.chunks[now.date().replace(day=1)][0]
        cursor = first - timedelta(days=1)
        while len(output) < count and cursor >= self.floor:
            older = self.ensure(cursor)
            rows = older.history(symbol, now, count - len(output))
            # Cold-start chunks can overlap earlier months; take strictly older rows.
            rows = tuple(b for b in rows if b.start.date() < first)
            output = rows + output
            first = self.chunks[cursor.replace(day=1)][0]
            cursor = first - timedelta(days=1)
        self.current = current
        return output[-count:]

    def adjustments(self, symbols, day):
        return self.ensure(day).adjustments(symbols, day)
