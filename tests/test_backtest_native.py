"""Scheduler lifecycle, checkpoint rebuilding and backend equivalence."""
from datetime import datetime, timedelta
from decimal import Decimal as D
from types import SimpleNamespace
import pickle

import pytest

from quantstone_backtest.account import Account
from quantstone_backtest.engine import Engine
from quantstone_backtest.matching import MatchingEngine
from quantstone_backtest.models import Bar, FeeModel, SHANGHAI
from quantstone_backtest.native_orders import _library


@pytest.fixture(params=["python", "rust"])
def backend(request, monkeypatch):
    monkeypatch.setenv("QUANTSTONE_BACKTEST_BACKEND", "auto")
    if request.param == "rust" and _library() is None:
        pytest.skip("build scripts/build_backtest_engine.py to test Rust")
    monkeypatch.setenv("QUANTSTONE_BACKTEST_BACKEND", request.param)
    return request.param


def test_active_lifecycle_and_checkpoint(backend):
    t = datetime(2026, 1, 5, 9, 30, tzinfo=SHANGHAI)
    exchange = MatchingEngine(Account(100000, FeeModel(0, 0, 0, 0)))
    first = exchange.submit("000001.SZ", "buy", 100, t, 10)
    second = exchange.submit("000002.SZ", "buy", 100, t, 10)
    exchange.submit("000001.SZ", "buy", 1, t, 10)  # rejected
    assert [o.id for o in exchange.active_orders()] == [first, second]
    exchange.cancel(first, t)
    restored = pickle.loads(pickle.dumps(exchange))
    assert [o.id for o in restored.active_orders()] == [second]
    assert restored.active_orders(symbol="unknown") == []
    assert restored.active_orders(price_type="vwap") == []
    restored.apply_corporate_action("000002.SZ", D("1.1"), t)
    assert not restored.active_orders()
    assert exchange.orders[second].status == "accepted"
    exchange.expire(t)
    assert not exchange.active_orders()
    assert len(exchange.orders) == 3


def test_backend_result_equivalence(backend, monkeypatch):
    bars = []
    for day in range(6):
        t = datetime(2026, 1, 5, 9, 30, tzinfo=SHANGHAI) + timedelta(days=day)
        for symbol in ("000001.SZ", "000002.SZ"):
            bars.append(Bar(symbol, t, t.replace(hour=15, minute=0), D(10), D(11),
                            D(9), D(10), volume=100000, vwap=D("10.05"),
                            upper_limit=D(10) if day == 2 else D(11)))
    def handle(c):
        for p in c.portfolio["positions"]:
            if p["sellable"]:
                c.order_all(p["symbol"], "sell", price="vwap")
        for symbol in ("000001.SZ", "000002.SZ"):
            c.order_value(symbol, 10000)
    def run():
        return Engine(bars, SimpleNamespace(handle_bar=handle), initial_cash=100000).run()
    actual = run()
    assert len(actual["trades"]) > 10
    monkeypatch.setenv("QUANTSTONE_BACKTEST_BACKEND", "python")
    assert actual == run()


def test_explicit_rust_missing_fails(monkeypatch):
    monkeypatch.setenv("QUANTSTONE_BACKTEST_BACKEND", "rust")
    monkeypatch.setenv("QUANTSTONE_BACKTEST_LIBRARY", "/missing/backtest.so")
    with pytest.raises(RuntimeError, match="未安装"):
        _library()
