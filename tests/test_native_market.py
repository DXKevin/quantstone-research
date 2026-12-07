from datetime import date, timedelta
from types import SimpleNamespace
import pyarrow as pa
import pytest
from quantstone_backtest.native_engine import kernel_module
from quantstone_backtest.native_market import PreparedDaily
from quantstone_backtest.data import DAILY,LIMITS,FACTORS,row_bar
from quantstone_backtest.engine import Engine,load_strategy


def market(row_slice=slice(None)):
    if kernel_module() is None:
        pytest.skip('native library not installed')
    days=[date(2026,11,2)+timedelta(days=i) for i in range(5)]
    daily=[]; limits=[]; factors=[]; bars=[]
    for i,d in list(enumerate(days))[row_slice]:
        for symbol in ['000001.SZ','600000.SH']:
            row=dict(ts_code=symbol,trade_date=d,open=10.0+i,high=11.0+i,low=9.0+i,close=10.5+i,vol=10000.0,amount=10500.0+i*1000)
            limit=dict(ts_code=symbol,trade_date=d,up_limit=20.0,down_limit=5.0)
            daily.append(row);limits.append(limit);factors.append(dict(ts_code=symbol,trade_date=d,adj_factor=1.0))
            bars.append(row_bar(row,'1d',{(symbol,d):limit}))
    tables={(dataset,days[0],days[-1]):pa.Table.from_pylist(rows) for dataset,rows in [(DAILY,daily),(LIMITS,limits),(FACTORS,factors)]}
    return PreparedDaily(SimpleNamespace(tables=tables),days[1]),bars,days


def test_native_market_visibility_and_full_replay():
    prepared,bars,days=market()
    assert prepared.core.row_count()==10
    code='''
def handle_bar(context):
    old=context.current('000001.SZ')
    if old: context.log(str(old.close))
    if not context.portfolio['positions']: context.order_value('000001.SZ',10000)
    else: context.order_all('000001.SZ','sell',price='vwap')
def after_trading(context):
    context.log(str(context.current('000001.SZ').close))
'''
    def loader(s):return [b for b in bars if b.symbol==s]
    options=dict(sessions=days[1:],start=days[1],end=days[-1],symbols=[],data_loader=loader)
    expected=Engine([],load_strategy(code),**options).run()
    def forbidden(s):raise AssertionError('per-symbol history must not be loaded')
    actual=Engine([],load_strategy(code),**{**options,'data_loader':forbidden},native_market=prepared).run()
    assert actual==expected
    assert len(prepared.history('000001.SZ',bars[2].start,100))==1


def test_native_market_checkpoint_extends_without_reloading_history(tmp_path):
    from quantstone_backtest.checkpoints import save_checkpoint, restore_checkpoint
    from quantstone_backtest.config import RunConfig
    prepared, _, days = market(slice(None, 3))
    code = '''
def handle_bar(context):
    if not context.portfolio['positions']: context.order_value('000001.SZ', 10000)
    else: context.order_all('000001.SZ', 'sell', price='vwap')
def after_trading(context):
    context.log(str(len(context.history('000001.SZ', 100))))
'''
    config = RunConfig(strategy=code, start=days[1], end=days[2])
    def forbidden(symbol):
        raise AssertionError('resume must not reload per-symbol history')
    path = tmp_path / 'checkpoint.pkl'
    first = Engine([], load_strategy(code), sessions=days[1:3], start=days[1], end=days[2],
                   data_loader=forbidden, native_market=prepared)
    first.run(checkpoint=lambda engine: save_checkpoint(path, engine, config))
    fresh, _, _ = market(slice(3, None))
    data = SimpleNamespace(bundle=SimpleNamespace(sessions=days[3:]), native_market=fresh,
                           load=forbidden, load_benchmark=forbidden)
    extended = config.model_copy(update={'end': days[-1]})
    resumed = restore_checkpoint(path, extended, data, lambda value: None, days[2])
    actual = resumed.run(resume=True)
    full, _, _ = market()
    expected = Engine([], load_strategy(code), sessions=days[1:], start=days[1], end=days[-1],
                      data_loader=forbidden, native_market=full).run()
    assert actual == expected
    assert len(resumed.native_market.history('000001.SZ', resumed.now, 100)) == 5



def monthly_fixture(end=date(2026, 3, 3), first=date(2026, 1, 29)):
    from quantstone_backtest.native_market import MonthlyDaily
    days = [date(2026, 1, 28), date(2026, 1, 29), date(2026, 1, 30),
            date(2026, 2, 2), date(2026, 2, 27), date(2026, 3, 2), date(2026, 3, 3)]
    daily, limits, factors = [], [], []
    for i, day in enumerate(days):
        symbol = '000001.SZ'
        daily.append(dict(ts_code=symbol, trade_date=day, open=10., high=11., low=9.,
                          close=10., vol=10000., amount=10000.))
        limits.append(dict(ts_code=symbol, trade_date=day, up_limit=11., down_limit=9.))
        factors.append(dict(ts_code=symbol, trade_date=day, adj_factor=1. if i < 3 else 1.1))
    tables = {ds: pa.Table.from_pylist(rows) for ds, rows in [(DAILY,daily),(LIMITS,limits),(FACTORS,factors)]}
    class Client:
        def __init__(self): self.calls = []
        def read(self, dataset, *, start, end):
            import pyarrow.compute as pc
            self.calls.append((dataset, start, end))
            t = tables[dataset]
            return t.filter(pc.and_(pc.greater_equal(t['trade_date'],start),pc.less_equal(t['trade_date'],end)))
    client = Client()
    monthly = MonthlyDaily(client, days[1], end, first)
    monthly.ensure(first)
    full = PreparedDaily(SimpleNamespace(tables={(ds,days[0],days[-1]):table for ds,table in tables.items()}), days[1])
    return monthly, full, days, client


def test_monthly_loading_cross_month_actions_and_history_equal_full():
    import pickle
    if kernel_module() is None: pytest.skip('native library not installed')
    monthly, full, days, client = monthly_fixture()
    assert all(end <= date(2026, 1, 31) for _, _, end in client.calls)
    code = """
def handle_bar(c):
    if not c.portfolio['positions']: c.order_value('000001.SZ',10000)
def after_trading(c):
    c.log(str([(b.end.isoformat(), str(b.close)) for b in c.history('000001.SZ',100)]))
"""
    options = dict(sessions=days[1:],start=days[1],end=days[-1],data_loader=lambda s: [])
    actual = Engine([],load_strategy(code),native_market=monthly,**options).run()
    expected = Engine([],load_strategy(code),native_market=full,**options).run()
    assert actual == expected
    assert len(client.calls) == 12  # first warmup crosses a year; other months read once
    assert len(pickle.dumps(monthly)) < 1000  # no quote arrays or SDK client


def test_monthly_checkpoint_reload_continues_identical_result(tmp_path):
    from quantstone_backtest.checkpoints import save_checkpoint, restore_checkpoint
    from quantstone_backtest.config import RunConfig
    if kernel_module() is None: pytest.skip('native library not installed')
    monthly, _, days, _ = monthly_fixture(end=date(2026,2,27))
    code = """
def handle_bar(c):
    if not c.portfolio['positions']: c.order_value('000001.SZ',10000)
def after_trading(c): c.log(str(len(c.history('000001.SZ',100))))
"""
    config = RunConfig(strategy=code,start=days[1],end=days[4])
    path = tmp_path/'checkpoint.pkl'
    engine = Engine([],load_strategy(code),native_market=monthly,sessions=days[1:5],
                    start=days[1],end=days[4],data_loader=lambda s: [])
    engine.run(checkpoint=lambda e: save_checkpoint(path,e,config))
    fresh, full, _, _ = monthly_fixture(first=days[5])
    data = SimpleNamespace(bundle=SimpleNamespace(sessions=days[5:]),native_market=fresh,
                           load=lambda s: [],load_benchmark=lambda s: [])
    restored = restore_checkpoint(path,config.model_copy(update={'end':days[-1]}),data,lambda p:None,days[4])
    actual = restored.run(resume=True)
    expected = Engine([],load_strategy(code),native_market=full,sessions=days[1:],start=days[1],
                      end=days[-1],data_loader=lambda s: []).run()
    assert actual == expected
