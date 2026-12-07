"""Whole-window Rust market store; only requested/current-day bars cross to Python."""
from collections.abc import Mapping
from datetime import date, time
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

    def __getstate__(self):
        return bytes(self.core.dump())

    def __setstate__(self, state):
        from .native_engine import kernel_module
        self.core = kernel_module().DailyMarket.restore(state)
        self._bar = lru_cache(maxsize=8192)(self._read_bar)

    def extend(self, other, after):
        self.core.extend(other.core, str(after))
        self._bar.cache_clear()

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

    def history(self, symbol, now, count):
        return tuple(self.convert(symbol, row) for row in self.core.history(
            symbol, str(now.date()), now.time() >= time(15), count))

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
