"""Full native callback loop compared to the Python reference, synthetic data only."""
import json
from datetime import datetime, timedelta
from decimal import Decimal as D
from pathlib import Path
from types import SimpleNamespace
import shutil
import subprocess
import pytest
from quantstone_backtest.engine import Engine
from quantstone_backtest.models import Bar, SHANGHAI


def test_independent_daily_runner_matches_python_reference(tmp_path, monkeypatch):
    if not shutil.which("cargo"):
        pytest.skip("Rust toolchain required for independent runner")
    monkeypatch.setenv("QUANTSTONE_BACKTEST_BACKEND", "python")
    symbols = ["000001.SZ", "600000.SH"]
    bars, rows = [], []
    for i in range(40):
        t = datetime(2026, 1, 5, 9, 30, tzinfo=SHANGHAI) + timedelta(days=i)
        for j, symbol in enumerate(symbols):
            op = D(10) + D(i % 5 + j) / 10
            close = op + D("0.15")
            ratio = D("1.013333") if i and i % 9 == 0 else D(1)
            upper = op if (i + j) % 13 == 0 else D(20)
            lower = D(1)
            vwap = op + D("0.05")
            bars.append(Bar(symbol, t, t.replace(hour=15, minute=0), op, close, op, close,
                            volume=100000, vwap=vwap, upper_limit=upper, lower_limit=lower,
                            adjustment_ratio=ratio))
            rows.append([symbol, dict(day=str(t.date()), open=str(op), close=str(close),
                volume="1000", upper=str(upper), lower=str(lower), ratio=str(ratio), vwap=str(vwap))])
    def handle(c):
        for p in c.portfolio["positions"]:
            if p["sellable"]:
                c.order_all(p["symbol"], "sell", price="vwap")
        for s in symbols:
            c.order_value(s, 10000)
    expected = Engine(bars, SimpleNamespace(handle_bar=handle)).run()
    source, target = tmp_path / "input.json", tmp_path / "output.json"
    source.write_text(json.dumps(dict(rows=rows, symbols=symbols)))
    repo = Path(__file__).resolve().parents[1]
    subprocess.run(["cargo", "run", "--quiet", "--locked", "--no-default-features",
        "--manifest-path", str(repo / "native/backtest-engine/Cargo.toml"),
        "--example", "daily_replay", "--", str(source), str(target)],
        check=True, capture_output=True, text=True, timeout=180)
    actual = json.loads(target.read_text())
    for key in ("orders", "trades", "position_history", "equity_curve", "logs"):
        assert actual[key] == expected[key], key
