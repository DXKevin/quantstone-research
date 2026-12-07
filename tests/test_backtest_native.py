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


def test_rust_executes_without_python_account_or_matcher(monkeypatch):
    from quantstone_backtest.native_engine import kernel_module, NativeAccount
    monkeypatch.setenv('QUANTSTONE_BACKTEST_BACKEND', 'auto')
    if kernel_module() is None:
        pytest.skip('native kernel not installed')
    monkeypatch.setenv('QUANTSTONE_BACKTEST_BACKEND', 'rust')
    def forbidden(*args, **kwargs):
        raise AssertionError('Python financial core was called')
    monkeypatch.setattr(Account, 'apply_fill', forbidden)
    monkeypatch.setattr(Account, 'reserve', forbidden)
    monkeypatch.setattr(MatchingEngine, 'match', forbidden)
    t = datetime(2026, 1, 5, 9, 30, tzinfo=SHANGHAI)
    bar = Bar('000001.SZ', t, t.replace(hour=15, minute=0), D(10), D(10), D(10), D(10))
    e = Engine([bar], SimpleNamespace(handle_bar=lambda c: c.order('000001.SZ', 'buy', 100)))
    assert isinstance(e.account, NativeAccount)
    assert len(e.run()['trades']) == 1


def test_rust_fractional_actions_and_execution_parity(monkeypatch):
    import random
    from quantstone_backtest.native_engine import kernel_module
    monkeypatch.setenv('QUANTSTONE_BACKTEST_BACKEND', 'auto')
    if kernel_module() is None:
        pytest.skip('native kernel not installed')
    rng = random.Random(1789)
    symbols = [f'{i:06d}.SZ' for i in range(1, 9)]
    bars = []
    for day in range(45):
        t = datetime(2026, 1, 5, 9, 30, tzinfo=SHANGHAI) + timedelta(days=day)
        for symbol in symbols:
            op = D(rng.randint(900, 1200)) / 100
            close = op + D(rng.randint(-50, 50)) / 100
            bars.append(Bar(symbol, t, t.replace(hour=15, minute=0), op, max(op,close), min(op,close), close,
                            volume=100000, vwap=(op+close)/2 if day % 13 else None,
                            upper_limit=op if rng.random() < .05 else op+1,
                            lower_limit=op if rng.random() < .05 else op-1,
                            adjustment_ratio=D('1.0139276851') if day % 7 == 0 else D(1)))
    def handle(c):
        for p in c.portfolio['positions']:
            if p['sellable']:
                c.order_all(p['symbol'], 'sell', price='vwap')
        for s in symbols:
            c.order_value(s, 10000)
    monkeypatch.setenv('QUANTSTONE_BACKTEST_BACKEND', 'python')
    expected = Engine(bars, SimpleNamespace(handle_bar=handle)).run()
    monkeypatch.setenv('QUANTSTONE_BACKTEST_BACKEND', 'rust')
    actual = Engine(bars, SimpleNamespace(handle_bar=handle)).run()
    assert len(actual['trades']) > 500
    assert actual == expected


def test_native_account_checkpoint_rebuild(monkeypatch):
    from quantstone_backtest.native_engine import kernel_module, create_native
    monkeypatch.setenv('QUANTSTONE_BACKTEST_BACKEND', 'auto')
    if kernel_module() is None:
        pytest.skip('native kernel not installed')
    account, exchange = create_native(100000, FeeModel())
    t = datetime(2026, 1, 5, 9, 30, tzinfo=SHANGHAI)
    order = exchange.submit('000001.SZ', 'buy', 100, t, 10)
    restored = pickle.loads(pickle.dumps(exchange))
    assert restored.account.runtime is restored.runtime
    assert restored.account.snapshot() == account.snapshot()
    assert [o.id for o in restored.active_orders()] == [order]
    bar = Bar('000001.SZ', t, t.replace(hour=15, minute=0), D(10), D(10), D(10), D(10))
    exchange.match({'000001.SZ': bar}, t)
    restored.match({'000001.SZ': bar}, t)
    assert restored.fills == exchange.fills
    assert restored.account.snapshot() == account.snapshot()


def test_tiny_vwap_and_high_precision_prices_match_python(monkeypatch):
    from quantstone_backtest.native_engine import kernel_module
    monkeypatch.setenv('QUANTSTONE_BACKTEST_BACKEND', 'auto')
    if kernel_module() is None:
        pytest.skip('native kernel not installed')
    price = D('0.09658469099387587375642244911')
    bars = []
    for day in range(3):
        t = datetime(2026, 1, 5, 9, 30, tzinfo=SHANGHAI) + timedelta(days=day)
        bars.append(Bar('000001.SZ', t, t.replace(hour=15, minute=0), D(1), D(1), price, price,
                        volume=1000000, vwap=price))
    def handle(c):
        if c.now.day == 5:
            c.order_value('000001.SZ', 1000)
        if c.now.day == 6:
            c.order_all('000001.SZ', 'sell', price='vwap')
    monkeypatch.setenv('QUANTSTONE_BACKTEST_BACKEND', 'python')
    expected = Engine(bars, SimpleNamespace(handle_bar=handle)).run()
    monkeypatch.setenv('QUANTSTONE_BACKTEST_BACKEND', 'rust')
    actual = Engine(bars, SimpleNamespace(handle_bar=handle)).run()
    assert actual == expected
    assert actual['trades'][1]['price'] == str(price)


def test_bar_checkpoint_preserves_decimal_scale_and_precision():
    t = datetime(2026, 1, 5, 9, 30, tzinfo=SHANGHAI)
    a = Bar('000001.SZ', t, t.replace(hour=15, minute=0), D('10.00'), D('10.00'), D('10.00'), D('10.00'),
            vwap=D('0.09658469099387587375642244911'))
    b = Bar('000002.SZ', t, t.replace(hour=15, minute=0), D('10.0'), D('10.0'), D('10.0'), D('10.0'))
    restored = pickle.loads(pickle.dumps([a,b]))
    assert restored == [a,b]
    assert restored[0].open.as_tuple() == D('10.00').as_tuple()
    assert restored[1].open.as_tuple() == D('10.0').as_tuple()
    assert str(restored[0].vwap) == '0.09658469099387587375642244911'
