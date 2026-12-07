"""Python strategy/report adapter for the Rust-owned account and exchange.

All reservations, fees, fills and positions are mutated by Kernel. Rust owns
order/fill history; Python materializes requested records at the typed boundary.
"""
from collections import deque
from collections.abc import Mapping, Sequence
from datetime import datetime, timedelta, timezone, time
from decimal import Decimal
from functools import lru_cache
import importlib.util
import os
from pathlib import Path
import sys

from .models import FeeModel, Fill, Order, Position, SHANGHAI, ZERO, decimal, display_shares, money

EPOCH = datetime(1970, 1, 1, tzinfo=timezone.utc)


def stamp(value):
    delta = value - EPOCH
    return (delta.days * 86400 + delta.seconds) * 1000000 + delta.microseconds


@lru_cache(maxsize=8192)
def instant(value):
    return (EPOCH + timedelta(microseconds=value)).astimezone(SHANGHAI)


@lru_cache(maxsize=4)
def _load(path):
    spec = importlib.util.spec_from_file_location("_backtest_native", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    if module.ABI_VERSION != 7:
        raise RuntimeError("Rust 回测内核版本不兼容，请重新构建")
    import hashlib
    module._loaded_binary_hash = hashlib.sha256(Path(path).read_bytes()).hexdigest()
    return module


def kernel_module():
    mode = os.environ.get("QUANTSTONE_BACKTEST_BACKEND", "auto")
    if mode not in ("auto", "python", "rust"):
        raise ValueError("QUANTSTONE_BACKTEST_BACKEND must be auto, python or rust")
    if mode == "python":
        return None
    path = Path(os.environ.get("QUANTSTONE_BACKTEST_LIBRARY",
                str(Path(sys.prefix) / "lib/libquantstone_backtest_engine.so")))
    if not path.exists():
        if mode == "rust":
            raise RuntimeError(f"Rust 回测内核未安装：{path}")
        return None
    return _load(str(path))


class Runtime:
    def __init__(self, initial, fees):
        self.kernel = kernel_module().Kernel(str(initial), [str(getattr(fees, k)) for k in
            ("commission_rate", "minimum_commission", "sell_tax_rate", "transfer_rate")])

    def __getstate__(self):
        return self.kernel.dump()

    def __setstate__(self, state):
        module = kernel_module()
        if module is None:
            raise ValueError("恢复 Rust 检查点需要原生内核")
        self.kernel = module.Kernel.restore(state)



class NativeLogs(Sequence):
    """Append-only Rust audit, with detached rows and incremental live export."""
    def __init__(self, runtime):
        self.runtime = runtime

    def __len__(self):
        return self.runtime.kernel.log_count()

    def append(self, row):
        self.runtime.kernel.append_log(row["time"], row["message"])

    def report_rows(self, start, end):
        import json
        return json.loads(self.runtime.kernel.log_rows(start, end))

    def __getitem__(self, key):
        import operator
        if isinstance(key, slice):
            start, stop, step = key.indices(len(self))
            if step == 1:
                return self.report_rows(start, max(start, stop))
            return [self[i] for i in range(start, stop, step)]
        index = operator.index(key)
        if index < 0:
            index += len(self)
        if not 0 <= index < len(self):
            raise IndexError(key)
        return self.report_rows(index, index + 1)[0]

    def __eq__(self, other):
        if not isinstance(other, Sequence):
            return NotImplemented
        return self[:] == list(other)


class NativeSessions(NativeLogs):
    """Daily snapshots retained in the native checkpoint audit section."""
    def __len__(self):
        return self.runtime.kernel.session_count()

    def append(self, row):
        raise TypeError("daily snapshots must be captured from the native account")

    def record(self, day):
        equity, net_value = self.runtime.kernel.record_session(day)
        return {"equity": Decimal(equity), "net_value": Decimal(net_value)}

    def report_rows(self, start, end):
        import json
        return json.loads(self.runtime.kernel.session_rows(start, end))


def writeoff(row):
    if row is None:
        return None
    row = dict(row)
    row["time"] = instant(row["time"]).isoformat()
    for key in ("last_price", "market_value_loss", "cost_loss", "recovery_value"):
        row[key] = Decimal(row[key])
    row["quantity"] = display_shares(row["quantity"])
    return row


class NativeAccount:
    def __init__(self, runtime, fees):
        self.runtime, self._fees = runtime, fees

    @property
    def fees(self):
        return self._fees

    @fees.setter
    def fees(self, value):
        self.runtime.kernel.set_fees([str(getattr(value, k)) for k in
            ("commission_rate", "minimum_commission", "sell_tax_rate", "transfer_rate")])
        self._fees = value

    @property
    def initial_cash(self):
        return Decimal(self.runtime.kernel.totals()[0])

    @property
    def positions(self):
        return {row[0]: Position(row[0], *(Decimal(v) for v in row[1:]))
                for row in self.runtime.kernel.positions()}

    @property
    def cash(self):
        return Decimal(self.runtime.kernel.totals()[1])

    @property
    def available_cash(self):
        return Decimal(self.runtime.kernel.totals()[2])

    @property
    def frozen_cash(self):
        return Decimal(self.runtime.kernel.totals()[3])

    @property
    def total_fees(self):
        return Decimal(self.runtime.kernel.totals()[4])

    @property
    def realized_pnl(self):
        return Decimal(self.runtime.kernel.totals()[5])

    @property
    def delisting_writeoffs(self):
        return [writeoff(row) for row in self.runtime.kernel.writeoffs()]

    def new_session(self):
        self.runtime.kernel.new_session()

    def has_position(self, symbol):
        return self.runtime.kernel.has_position(symbol)

    def get_position(self, symbol):
        row = self.runtime.kernel.position(symbol)
        return Position(row[0], *(Decimal(v) for v in row[1:])) if row else None

    def mark(self, prices):
        self.runtime.kernel.mark([(s, str(prices[s])) for s in self.runtime.kernel.held_symbols() if s in prices])

    def snapshot(self):
        initial, cash, available, frozen, fees, realized = map(Decimal, self.runtime.kernel.totals())
        positions = [p.snapshot() for p in self.positions.values()]
        value = sum((p["market_value"] for p in positions), ZERO)
        equity = cash + value
        return {"initial_cash": initial, "cash": cash, "available_cash": available, "frozen_cash": frozen,
                "market_value": value, "equity": equity, "net_value": equity / initial,
                "realized_pnl": realized, "unrealized_pnl": sum((p["unrealized_pnl"] for p in positions), ZERO),
                "total_pnl": equity - initial, "total_fees": fees, "positions": positions,
                "delisting_writeoffs": self.delisting_writeoffs}


def _order(data):
    data = dict(data)
    for key in ("quantity", "filled_quantity"):
        data[key] = display_shares(data[key])
    for key in ("created_at", "updated_at"):
        data[key] = instant(data[key])
    for key in ("reference_price", "limit_price", "cash_budget"):
        if data[key] is not None:
            data[key] = Decimal(data[key])
    return Order(**data)


def _fill(data):
    data = dict(data)
    data["quantity"] = display_shares(data["quantity"])
    data["timestamp"] = instant(data["timestamp"])
    data["price"], data["realized_pnl"] = Decimal(data["price"]), Decimal(data["realized_pnl"])
    data["fees"] = dict(zip(("commission", "tax", "transfer"), map(Decimal, data["fees"])))
    return Fill(**data)


class NativeOrders(Mapping):
    """Read-only compatibility view; records are owned by the Rust audit store."""
    def __init__(self, runtime):
        self.runtime = runtime

    def __len__(self):
        return self.runtime.kernel.order_count()

    def __iter__(self):
        return (f"O{i:06d}" for i in range(1, len(self) + 1))

    def __getitem__(self, key):
        if not isinstance(key, str) or not key.startswith("O") or not key[1:].isascii() or not key[1:].isdigit():
            raise KeyError(key)
        identifier = int(key[1:])
        if key != f"O{identifier:06d}" or not 0 < identifier <= len(self):
            raise KeyError(key)
        data = self.runtime.kernel.audit_order(identifier)
        if data is None:
            raise KeyError(key)
        return _order(data)


class NativeFills(Sequence):
    """Indexing and iteration materialize only the requested immutable fills."""
    def __init__(self, runtime):
        self.runtime = runtime

    def __len__(self):
        return self.runtime.kernel.fill_count()

    def __getitem__(self, index):
        if isinstance(index, slice):
            return [self[i] for i in range(*index.indices(len(self)))]
        from operator import index as as_index
        index = as_index(index)
        if index < 0:
            index += len(self)
        if not 0 <= index < len(self):
            raise IndexError(index)
        return _fill(self.runtime.kernel.audit_fill(index))

    def report_rows(self, start, end):
        import json
        return json.loads(self.runtime.kernel.trade_rows(start, end))

    def __eq__(self, other):
        return isinstance(other, Sequence) and len(self) == len(other) and all(a == b for a, b in zip(self, other))


class NativeExchange:
    def __init__(self, account):
        self.account = account
        self.runtime = account.runtime
        self.orders, self.fills, self.reports = NativeOrders(self.runtime), NativeFills(self.runtime), deque()
        self._active = {}

    def _drain(self):
        for kind, data in self.runtime.kernel.drain():
            report = _order(data) if kind == "order" else _fill(data)
            if kind == "order":
                if report.status == "accepted":
                    self._active[report.id] = report
                else:
                    self._active.pop(report.id, None)
            self.reports.append((kind, report))

    def _submit(self, symbol, side, quantity, timestamp, reference, limit, sizing, kind, budget):
        id = self.runtime.kernel.submit((symbol, side, str(quantity), stamp(timestamp), str(reference or ZERO),
                None if limit is None else str(limit), sizing, kind, None if budget is None else str(budget),
                timestamp.time() > time(9, 30)))
        self._drain()
        return id

    def submit(self, symbol, side, quantity, timestamp, reference_price, limit_price=None, *,
               allow_fractional=False, price_type="open"):
        if side not in ("buy", "sell"):
            raise ValueError("side 必须是 buy 或 sell")
        if allow_fractional and not isinstance(quantity, int):
            quantity = decimal(quantity)
        if isinstance(quantity, bool) or (not allow_fractional and not isinstance(quantity, int)) or quantity <= 0:
            raise ValueError("quantity 必须为正整数股数")
        price = decimal(limit_price) if limit_price is not None else None
        if price is not None and price <= ZERO:
            raise ValueError("限价必须大于零")
        if price_type not in ("open", "vwap"):
            raise ValueError("委托价格类型仅支持 open 或 vwap")
        if price_type == "vwap" and (side != "sell" or price is not None):
            raise ValueError("vwap 仅支持无附加限价的全天均价卖出")
        reference = decimal(reference_price) if reference_price is not None else price
        return self._submit(symbol, side, quantity, timestamp, reference, price, "fixed", price_type, None)

    def submit_all(self, symbol, side, timestamp, reference_price, *, price_type="open"):
        if side == "sell":
            quantity = display_shares(self.runtime.kernel.available_quantity(symbol))
            if quantity <= 0:
                raise ValueError("没有可卖持仓")
            return self.submit(symbol, side, quantity, timestamp, reference_price,
                               allow_fractional=True, price_type=price_type)
        if side != "buy":
            raise ValueError("side 必须是 buy 或 sell")
        if price_type != "open":
            raise ValueError("买入价格类型仅支持 open")
        reference = decimal(reference_price) if reference_price is not None else None
        return self._submit(symbol, side, 0, timestamp, reference, None, "all_cash", price_type, None)

    def submit_value(self, symbol, value, timestamp, reference_price):
        budget = money(value)
        if budget <= ZERO:
            raise ValueError("买入预算必须大于零")
        return self._submit(symbol, "buy", 0, timestamp, decimal(reference_price or ZERO), None, "cash_budget", "open", budget)

    def audit_result(self):
        import json
        return json.loads(self.runtime.kernel.audit_report())

    def active_orders(self, *, symbol=None, price_type=None):
        orders = self._active.values()
        return [o for o in orders if (symbol is None or o.symbol == symbol)
                and (price_type is None or o.price_type == price_type)]

    def cancel(self, order_id, timestamp):
        if order_id not in self.orders:
            raise ValueError("订单不存在")
        result = self.runtime.kernel.cancel(int(order_id[1:]), stamp(timestamp))
        self._drain()
        return result

    def match(self, bars, timestamp, *, price_type="open", missing_reason=None):
        eligible = [o for o in self.active_orders(price_type=price_type) if o.created_at <= timestamp]
        missing = {o.symbol: missing_reason(o.symbol, timestamp) for o in eligible
                   if o.symbol not in bars} if missing_reason else {}
        symbols = {o.symbol for o in eligible}
        if price_type == "open":
            symbols.update(self.runtime.kernel.held_symbols())
        def optional(v):
            return None if v is None else str(v)
        rows = [(s, str(b.open), optional(b.vwap), optional(b.upper_limit), optional(b.lower_limit),
                 b.volume > 0, b.frequency == "1d", stamp(b.end)) for s in symbols if (b := bars.get(s)) is not None]
        self.runtime.kernel.execute(rows, stamp(timestamp), price_type, missing)
        self._drain()

    def expire(self, timestamp, reason="回测结束，未成交"):
        self.runtime.kernel.expire(stamp(timestamp), reason)
        self._drain()

    def apply_corporate_action(self, symbol, ratio, timestamp):
        ratio = decimal(ratio)
        before, after = self.runtime.kernel.reinvest(symbol, str(ratio), stamp(timestamp))
        self._drain()
        return {"symbol": symbol, "ratio": ratio, "quantity_before": display_shares(before), "quantity_after": display_shares(after)}

    def write_off_delisted(self, symbol, timestamp):
        event = self.runtime.kernel.write_off(symbol, stamp(timestamp))
        self._drain()
        return writeoff(event)


def create_native(initial, fees):
    fees = fees or FeeModel()
    runtime = Runtime(initial, fees)
    account = NativeAccount(runtime, fees)
    return account, NativeExchange(account)


def supported_initial_values(bars):
    # Rust decimal is exact within its 256-bit coefficient / wide-exponent envelope.
    # Decide compatibility before starting; never switch an executing account.
    for bar in bars:
        for key in ("open", "high", "low", "close", "vwap", "upper_limit", "lower_limit", "adjustment_ratio"):
            value = getattr(bar, key)
            if value is not None:
                if not isinstance(value, Decimal):
                    return False
                _, digits, exponent = value.as_tuple()
                if exponent < -32700 or exponent > 32700 or len(digits) > 76:
                    return False
    return True


def backend_fingerprint():
    module = kernel_module()
    return module._loaded_binary_hash if module is not None else "python"
