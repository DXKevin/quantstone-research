"""Native-owned history, streamed checkpoint sections, portable resume and failure safety."""
from datetime import datetime
from decimal import Decimal
from types import SimpleNamespace
import shutil

import pytest

from quantstone_backtest.config import RunConfig
from quantstone_backtest.engine import Engine
from quantstone_backtest.models import Bar, SHANGHAI
from quantstone_backtest import checkpoints
from quantstone_backtest.native_engine import Runtime, kernel_module, NativeOrders, NativeFills


@pytest.fixture
def engine(monkeypatch):
    monkeypatch.setenv("QUANTSTONE_BACKTEST_BACKEND", "auto")
    if kernel_module() is None:
        pytest.skip("native library required")
    monkeypatch.setenv("QUANTSTONE_BACKTEST_BACKEND", "rust")
    t = datetime(2026, 1, 5, 9, 30, tzinfo=SHANGHAI)
    bar = Bar("000001.SZ", t, t.replace(hour=15, minute=0), *([Decimal(10)] * 4))
    e = Engine([bar], SimpleNamespace(handle_bar=lambda c: c.order("000001.SZ", "buy", 100)))
    e.run()
    return e


def test_history_queries_are_detached_and_survive_event_drain(engine):
    x = engine.exchange
    assert isinstance(x.orders, NativeOrders) and isinstance(x.fills, NativeFills)
    assert not x._active and not x.reports
    order = x.orders["O000001"]
    order.status = "changed outside engine"
    assert x.orders["O000001"].status == "filled"
    assert list(x.orders) == ["O000001"]
    for key in ("O1", "invalid", "O000002", 1):
        with pytest.raises(KeyError):
            x.orders[key]
    assert x.fills[-1] == x.fills[0] == x.fills[:][0]
    assert x.fills[::-1] == list(reversed(x.fills))
    x.fills[0].fees["tax"] = Decimal(999)
    assert x.fills[0].fees["tax"] == 0
    with pytest.raises(IndexError):
        x.fills[1]


def test_checkpoint_streams_history_without_runtime_pickle_and_is_portable(engine, tmp_path, monkeypatch):
    def forbidden(*args):
        raise AssertionError("full runtime audit went through Python pickle")
    monkeypatch.setattr(Runtime, "__getstate__", forbidden)
    # Deliberate shared references in user state must still point to one runtime.
    engine.context.state.audit_reference = engine.exchange.fills
    config = RunConfig(strategy="def handle_bar(c): pass")
    original = tmp_path / "checkpoint.pkl"
    checkpoints.save_checkpoint(original, engine, config)
    assert original.read_bytes().startswith(checkpoints._BUNDLE_MAGIC)
    copy = tmp_path / "copied" / "resume.pkl"
    copy.parent.mkdir()
    shutil.copyfile(original, copy)
    original.unlink()
    restored = checkpoints._read_payload(copy)["engine"]
    assert restored.account.runtime is restored.exchange.runtime
    assert restored.context.state.audit_reference.runtime is restored.exchange.runtime
    assert restored.exchange.fills == engine.exchange.fills
    assert dict(restored.exchange.orders) == dict(engine.exchange.orders)
    assert restored.account.snapshot() == engine.account.snapshot()
    assert restored.position_history == engine.position_history
    assert restored.logs == engine.logs


def test_checkpoint_rejects_truncated_audit(engine, tmp_path):
    path = tmp_path / "checkpoint.pkl"
    checkpoints.save_checkpoint(path, engine, RunConfig(strategy="pass"))
    content = path.read_bytes()
    for truncated in (content[:10], content[:-1], content + b"garbage"):
        path.write_bytes(truncated)
        with pytest.raises(ValueError, match="检查点"):
            checkpoints._read_payload(path)


def test_failed_checkpoint_replace_keeps_previous_snapshot(engine, tmp_path, monkeypatch):
    path = tmp_path / "checkpoint.pkl"
    config = RunConfig(strategy="pass")
    checkpoints.save_checkpoint(path, engine, config)
    before = path.read_bytes()
    old_loader = engine.data_loader
    def fail(*args):
        raise OSError("write interrupted")
    monkeypatch.setattr(checkpoints.os, "replace", fail)
    with pytest.raises(OSError, match="interrupted"):
        checkpoints.save_checkpoint(path, engine, config)
    assert path.read_bytes() == before
    assert engine.data_loader is old_loader
    assert list(tmp_path.iterdir()) == [path]


def test_native_report_and_live_rows_do_not_rebuild_fill_objects(engine, tmp_path, monkeypatch):
    from quantstone_backtest.models import jsonable
    from quantstone_backtest.live_store import LiveWriter, daily_trade_totals
    x = engine.exchange
    expected = {"orders": jsonable(list(x.orders.values())), "trades": jsonable(list(x.fills)),
                "logs": list(engine.logs), "position_history": list(engine.position_history)}
    def forbidden(*args):
        raise AssertionError("reconstructed fill objects for report")
    monkeypatch.setattr(NativeFills, "__getitem__", forbidden)
    assert x.audit_result() == expected
    assert x.fills.report_rows(0, 1) == expected["trades"]
    live = LiveWriter(tmp_path)
    live.flush(engine, force=True)
    live.flush(engine, force=True)
    assert daily_trade_totals(tmp_path) == [{"date": "2026-01-05", "buy": 1000., "sell": 0., "trade_count": 1}]


def test_native_logs_detached_unicode_and_batch_export(engine, monkeypatch):
    from quantstone_backtest.native_engine import NativeLogs
    assert isinstance(engine.logs, NativeLogs)
    row = {"time": "2026-01-05T15:01:00+08:00", "message": "停牌告警：中文 🧪\n第二行"}
    engine.logs.append(row)
    row["message"] = "changed"
    assert engine.logs[-1]["message"] == "停牌告警：中文 🧪\n第二行"
    detached = engine.logs[-1]
    detached["message"] = "changed again"
    expected = engine.logs[:]
    assert engine.logs[::-1] == expected[::-1]
    assert engine.logs[4:1] == []
    with pytest.raises(IndexError):
        engine.logs[len(engine.logs)]
    def forbidden(*args):
        raise AssertionError("report rebuilt logs through individual Python rows")
    monkeypatch.setattr(NativeLogs, "__getitem__", forbidden)
    assert engine.exchange.audit_result()["logs"] == expected
    assert engine.logs.report_rows(0, len(engine.logs)) == expected


def test_native_session_snapshot_is_detached_and_matches_decimal_valuation(engine, monkeypatch):
    from quantstone_backtest.native_engine import NativeSessions
    from quantstone_backtest.models import jsonable
    history = engine.position_history
    assert isinstance(history, NativeSessions)
    engine.exchange.apply_corporate_action("000001.SZ", Decimal("1.013333"), engine.now)
    engine.account.mark({"000001.SZ": Decimal("11.234567")})
    snapshot = engine.account.snapshot()
    expected = jsonable({"date": "2026-01-06", **{key: snapshot[key] for key in
        ("positions", "equity", "cash", "total_pnl", "market_value")}})
    summary = history.record("2026-01-06")
    assert summary == {key: snapshot[key] for key in ("equity", "net_value")}
    assert history[-1] == expected
    engine.account.mark({"000001.SZ": Decimal("12")})
    assert history[-1] == expected
    detached = history[-1]
    detached["positions"].clear()
    assert history[-1] == expected
    def forbidden(*args):
        raise AssertionError("report reconstructed individual daily snapshots")
    monkeypatch.setattr(NativeSessions, "__getitem__", forbidden)
    assert engine.exchange.audit_result()["position_history"][-1] == expected
    assert history.report_rows(len(history) - 1, len(history)) == [expected]
