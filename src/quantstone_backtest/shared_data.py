"""Per-run, symbol-indexed Arrow data; no persistent market-data copies."""
import threading

from .data import DAILY, FACTORS, LIMITS, INDEX_DAILY


class SharedDailyData:
    datasets = {DAILY, FACTORS, LIMITS, INDEX_DAILY}

    def __init__(self, client):
        self.client = client
        self.symbol_fallback = False
        self.tables = {}
        self.indexes = {}
        self.locks = {}
        self.guard = threading.Lock()

    @property
    def reads_are_cached(self):
        return not self.symbol_fallback and self.datasets.issubset({key[0] for key in self.tables})

    def preload(self, dataset, start, end):
        key = dataset, start, end
        with self.guard:
            lock = self.locks.setdefault(key, threading.Lock())
        with lock:
            if key not in self.tables:
                import pyarrow.compute as pc
                import pyarrow as pa
                from datetime import date, timedelta
                from .data import as_date
                cursor, stop = as_date(start), as_date(end)
                parts = []
                empty_error = None
                while cursor <= stop:
                    boundary = min(date(cursor.year, 12, 31), stop)
                    try:
                        parts.append(self.client.read(dataset, start=cursor, end=boundary))
                    except RuntimeError as exc:
                        from urllib.error import HTTPError
                        # The SDK reports an empty catalog range as HTTP 422,
                        # e.g. a final year containing only New Year's Day.
                        if not (str(exc) == "数据集尚无已发布数据"
                                and isinstance(exc.__cause__, HTTPError)
                                and exc.__cause__.code == 422):
                            raise
                        empty_error = exc
                    cursor = boundary + timedelta(days=1)
                if not parts:
                    if empty_error is not None:
                        raise empty_error
                    raise ValueError("行情开始日期不能晚于结束日期")
                # One range cache: all years are ready before replay. Empty years
                # may have inferred null types, so promote their schemas safely.
                table = pa.concat_tables(parts, promote_options="default")
                index = {}
                if table.num_rows:
                    keys = [("ts_code", "ascending")]
                    if "trade_date" in table.column_names:
                        keys.append(("trade_date", "ascending"))
                    table = table.take(pc.sort_indices(table, sort_keys=keys))
                    counts = pc.value_counts(table["ts_code"]).to_pylist()
                    offset = 0
                    for row in sorted(counts, key=lambda r: r["values"]):
                        index[row["values"]] = (offset, row["counts"])
                        offset += row["counts"]
                self.indexes[key] = index
                self.tables[key] = table
        return key

    def read(self, dataset, *, start=None, end=None, **filters):
        symbol = filters.get("ts_code")
        if dataset not in self.datasets or set(filters) != {"ts_code"} or not isinstance(symbol, str):
            return self.client.read(dataset, start=start, end=end, **filters)
        with self.guard:
            key = next((k for k in self.tables if k[0] == dataset and k[1] <= start and k[2] >= end), None)
        if key is None and self.symbol_fallback:
            return self.client.read(dataset, start=start, end=end, **filters)
        if key is None:
            key = self.preload(dataset, start, end)
        offset, count = self.indexes[key].get(symbol, (0, 0))
        table = self.tables[key].slice(offset, count)
        if (start, end) != key[1:] and table.num_rows:
            import pyarrow as pa
            import pyarrow.compute as pc
            dates = table["trade_date"]
            # SDK date columns may be Arrow dates or ISO strings.
            from .data import as_date
            a, b = (str(start), str(end)) if pa.types.is_string(dates.type) else (as_date(start), as_date(end))
            table = table.filter(pc.and_(pc.greater_equal(dates, a), pc.less_equal(dates, b)))
        return table
