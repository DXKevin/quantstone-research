from datetime import date, timedelta

import pyarrow as pa
import pytest

from quantstone_factor.market_view import AUCTION, DAILY, MINUTE, LIMITS, load_market


class Client:
    def __init__(self, data):
        self.data = data
        self.calls = []

    def read(self, dataset, **kwargs):
        self.calls.append((dataset, kwargs))
        value = self.data[dataset]
        if isinstance(value, Exception):
            raise value
        return pa.Table.from_pylist(value)


def test_intraday_keeps_raw_order_units_and_partial_failure():
    client = Client({
        AUCTION: [
            dict(event_time=92457000, event_seq=1, matched_amount=24000., matched_volume=20, unmatched_volume=5, book_side='买盘'),
            dict(event_time=92457000, event_seq=0, matched_amount=11000., matched_volume=10, unmatched_volume=2, book_side='卖盘'),
            dict(event_time=92501000, event_seq=0, matched_amount=1., matched_volume=1, unmatched_volume=0, book_side='买盘'),
        ],
        MINUTE: RuntimeError('分钟源暂不可用'),
    })
    result = load_market('000001.SZ', '2024-01-02', 'intraday', client)
    assert [r['price'] for r in result['auction']] == [11., 12.]
    assert result['auction'][0]['offset'] == 9*3600+24*60+57
    assert result['auction'][0]['volume'] == 10
    assert result['minute'] == []
    assert '分钟源暂不可用' in result['warnings'][0]
    assert all(kwargs['ts_code'] == '000001.SZ' for _, kwargs in client.calls)


def test_minutes_use_end_labels_and_do_not_fill_gaps():
    client = Client({AUCTION: [], MINUTE: [
        dict(bar_time=t, open=10., high=11., low=9., close=10., volume=1, amount=1000.)
        for t in [93000, 93100, 93300, 113000, 120000, 130000, 130100, 150000]
    ]})
    result = load_market('000001.SZ', '2024-01-02', 'intraday', client)
    assert [r['time'] for r in result['minute']] == ['09:31:00', '09:33:00', '11:30:00', '13:01:00', '15:00:00']


@pytest.mark.parametrize('missing_base', [False, True])
def test_daily_uses_selected_day_adjustment_and_trading_day_window(missing_base):
    days = [date(2024, 1, 1)+timedelta(days=i) for i in range(100)]
    day = str(days[50])
    client = Client({
        'tushare.cn.stock.trade_cal': [dict(cal_date=d, is_open=1) for d in days],
        DAILY: [dict(trade_date=days[i], open=10., high=12., low=9., close=11., vol=50., amount=5.) for i in [49, 50, 51]],
        'tushare.cn.stock.adj_factor': [dict(trade_date=days[i], adj_factor=1. if i==49 else 2.) for i in [49, 50, 51] if not (missing_base and i==50)],
    })
    result = load_market('000001.SZ', day, 'daily', client)
    assert len(result['dates']) == 61
    assert result['dates'][30] == day
    assert result['daily'][0]['open'] == (10. if missing_base else 5.)
    assert result['daily'][1]['open'] == 10.
    assert bool(result['warnings']) == missing_base
    for dataset, kwargs in client.calls:
        if dataset != 'tushare.cn.stock.trade_cal':
            assert kwargs['start'] == str(days[20])
            assert kwargs['end'] == str(days[80])
            assert kwargs['ts_code'] == '000001.SZ'


def test_market_endpoint_rejects_outside_samples(tmp_path, monkeypatch):
    import sqlite3
    from fastapi.testclient import TestClient
    from quantstone_backtest.api import create_app
    from quantstone_factor import api, market_view
    with sqlite3.connect(tmp_path/'results.sqlite') as db:
        db.execute('CREATE TABLE values_table(day TEXT, symbol TEXT)')
        db.execute("INSERT INTO values_table VALUES ('2024-01-02', '000001.SZ')")
    monkeypatch.setattr(api, 'completed', lambda *_: tmp_path)
    monkeypatch.setattr(market_view, 'load_market', lambda symbol, day, view: dict(symbol=symbol, day=day, view=view))
    with TestClient(create_app(tmp_path/'runs', data_source='demo')) as client:
        url='/api/factor-runs/example/market'
        assert client.get(url, params=dict(day='2024-01-02', symbol='000001.SZ')).json()['view'] == 'intraday'
        assert client.get(url, params=dict(day='2024-01-02', symbol='000002.SZ')).status_code == 404
        assert client.get(url, params=dict(day='bad', symbol='000001.SZ')).status_code == 422
        assert client.get(url, params=dict(day='2024-01-02', symbol='../secret')).status_code == 422


@pytest.mark.parametrize('reference', [10., 0., None, float('nan')])
def test_intraday_reference_is_daily_pre_close(reference):
    client = Client({AUCTION: [], MINUTE: [], LIMITS: [dict(trade_date='2024-01-02', up_limit=11., down_limit=9.)], DAILY: [
        dict(trade_date='2024-01-01', pre_close=999.),
        dict(trade_date='2024-01-02', pre_close=reference),
    ]})
    result = load_market('000001.SZ', '2024-01-02', 'intraday', client)
    assert result['reference_price'] == (10. if reference == 10. else None)
    assert bool(result['warnings']) == (reference != 10.)


@pytest.mark.parametrize('upper,lower,valid', [(12., 8., True), (11., 9., True), (None, None, False), (0., 0., False), (9., 11., False), (float('inf'), 9., False)])
def test_intraday_uses_actual_daily_limits(upper, lower, valid):
    client = Client({AUCTION: [], MINUTE: [], DAILY: [dict(trade_date='2024-01-02', pre_close=10.)],
                     LIMITS: [dict(trade_date='2024-01-01', up_limit=99., down_limit=1.),
                              dict(trade_date='2024-01-02', up_limit=upper, down_limit=lower)]})
    result = load_market('000001.SZ', '2024-01-02', 'intraday', client)
    assert result['up_limit'] == (upper if valid else None)
    assert result['down_limit'] == (lower if valid else None)
    assert bool(result['warnings']) == (not valid)


def test_intraday_average_includes_opening_trade_once_and_weights_volume():
    client = Client({AUCTION: [dict(event_time=92457000, matched_amount=999999., matched_volume=100., unmatched_volume=0)],
                     DAILY: [], LIMITS: [], MINUTE: [
        dict(bar_time=93000, amount=1000., volume=1.),
        dict(bar_time=93100, amount=6000., volume=3.),
        dict(bar_time=93200, amount=0., volume=0.),
        dict(bar_time=93300, amount=1000., volume=1.),
    ]})
    result = load_market('000001.SZ', '2024-01-02', 'intraday', client)
    assert [r['average_price'] for r in result['minute']] == [17.5, 17.5, 16.]


@pytest.mark.parametrize('bad_row', [dict(bar_time=93200, amount=None, volume=1.), dict(bar_time=93300, amount=1000., volume=1.)])
def test_intraday_average_does_not_bridge_missing_turnover_or_minutes(bad_row):
    client = Client({AUCTION: [], DAILY: [], LIMITS: [], MINUTE: [
        dict(bar_time=93000, amount=1000., volume=1.),
        dict(bar_time=93100, amount=1000., volume=1.), bad_row,
        dict(bar_time=93400, amount=1000., volume=1.)]})
    result = load_market('000001.SZ', '2024-01-02', 'intraday', client)
    assert [r['average_price'] for r in result['minute']] == [10., None, None]
    assert any('累计均价不绘制' in w for w in result['warnings'])
