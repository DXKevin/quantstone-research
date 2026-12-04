"""Read-only, single-security market inspection through the public Data SDK."""
from concurrent.futures import ThreadPoolExecutor
from datetime import date
import math
import os

DAILY = 'tushare.cn.stock.daily'
LIMITS = 'tushare.cn.stock.stk_limit'
MINUTE = 'tb_sbkj2077.cn.stock.minute_1m'
AUCTION = 'tb_lhsjk.cn.stock.auction_process'


def number(value):
    try:
        value = float(value)
        return value if math.isfinite(value) else None
    except (TypeError, ValueError):
        return None


def day_string(value):
    return str(value)[:10]


def clock(value, milliseconds=False):
    stamp = int(value)
    if milliseconds:
        stamp //= 1000
    hour, minute, second = stamp // 10000, stamp // 100 % 100, stamp % 100
    if not (0 <= hour < 24 and 0 <= minute < 60 and 0 <= second < 60):
        raise ValueError('无效行情时间')
    return f'{hour:02}:{minute:02}:{second:02}'


def load_market(symbol, day, view, client=None):
    if client is None:
        from quantstone_sdk import QuantStoneClient
        client = QuantStoneClient(os.environ.get('QUANTSTONE_API_URL', 'http://127.0.0.1:5173/api/v1'), timeout=45)
    warnings = []

    def read(dataset, start=day, end=day, **keys):
        return client.read(dataset, start=start, end=end, ts_code=symbol, **keys).to_pylist()

    if view == 'intraday':
        # Each source fails independently so an unavailable auction never hides minutes.
        with ThreadPoolExecutor(max_workers=4) as pool:
            pending = [(kind, pool.submit(read, source)) for kind, source in [('auction', AUCTION), ('minute', MINUTE), ('daily', DAILY), ('limits', LIMITS)]]
            sources = {}
            for kind, future in pending:
                try:
                    sources[kind] = future.result()
                except Exception as exc:
                    sources[kind] = []
                    warnings.append(f'{dict(auction="竞价", minute="分钟", daily="昨收参考", limits="涨跌停价")[kind]}数据读取失败：{exc}')
        auction = []
        for r in sorted(sources['auction'], key=lambda r: (r['event_time'], r.get('event_seq', 0))):
            t = int(r['event_time'])
            if not 91500000 <= t <= 92500000:
                continue
            volume, amount = number(r.get('matched_volume')), number(r.get('matched_amount'))
            auction.append(dict(time=clock(t, True), offset=(t//10000000)*3600+(t//100000 % 100)*60+(t//1000 % 100)+(t%1000)/1000,
                                price=amount/(volume*100) if volume and volume > 0 and amount is not None else None,
                                volume=volume, amount=amount, unmatched=number(r.get('unmatched_volume')), side=r.get('book_side') or '未知'))
        missing = sum(r['price'] is None for r in auction)
        if missing:
            warnings.append(f'竞价 {len(auction)} 帧中 {missing} 帧缺少有效匹配价，图中保留断点。')
        minute = []
        total_amount = total_volume = 0.
        average_valid = True
        previous_slot = 0
        for r in sorted(sources['minute'], key=lambda r: r['bar_time']):
            t = int(r['bar_time'])
            if t == 93000:
                a, v = number(r.get('amount')), number(r.get('volume'))
                if a is not None and v is not None and a >= 0 and v >= 0 and (v > 0 or a == 0):
                    total_amount += a
                    total_volume += v
                else:
                    average_valid = False
            # Source uses ending labels: the additional 09:30 row isn't a completed minute.
            if not (93000 < t <= 113000 or 130000 < t <= 150000):
                continue
            slot = (t//10000)*60 + (t//100 % 100) - (90 if t >= 130000 else 0) - 570
            a, v = number(r.get('amount')), number(r.get('volume'))
            if slot != previous_slot + 1 or a is None or v is None or a < 0 or v < 0 or (v == 0 and a != 0):
                average_valid = False
            previous_slot = slot
            if average_valid:
                total_amount += a
                total_volume += v
            minute.append(dict(time=clock(t), average_price=total_amount/(total_volume*100) if average_valid and total_volume > 0 else None,
                               **{k: number(r.get(k)) for k in ('open', 'high', 'low', 'close', 'volume', 'amount')}))
        if minute and not average_valid:
            warnings.append('分钟成交额、成交量或时段存在缺失，缺失后的累计均价不绘制。')
        if minute and not any(int(r['bar_time']) == 93000 for r in sources['minute']):
            warnings.append('缺少09:30开盘成交记录，均价仅按已提供的盘中分钟成交计算。')
        reference = next((number(r.get('pre_close')) for r in sources['daily']
                          if day_string(r.get('trade_date')) == day and number(r.get('pre_close')) is not None
                          and number(r.get('pre_close')) > 0), None)
        if reference is None:
            warnings.append('当日行情昨收价缺失，涨跌幅暂不可用。')
        limits = next((r for r in sources['limits'] if day_string(r.get('trade_date')) == day), {})
        upper, lower = number(limits.get('up_limit')), number(limits.get('down_limit'))
        if upper is None or lower is None or not 0 < lower < upper:
            upper = lower = None
            warnings.append('当日无有效涨跌停范围，价格轴使用自动范围。')
        return dict(day=day, symbol=symbol, auction=auction, minute=minute, reference_price=reference,
                    up_limit=upper, down_limit=lower, warnings=warnings)
    calendar = sorted({day_string(r['cal_date']) for r in client.read('tushare.cn.stock.trade_cal', exchange='SSE').to_pylist()
                       if str(r.get('is_open')) in ('1', 'True')})
    before = [d for d in calendar if d < day][-30:]
    after = [d for d in calendar if d > day][:30]
    dates = before + [day] + after
    with ThreadPoolExecutor(max_workers=2) as pool:
        prices = pool.submit(read, DAILY, dates[0], dates[-1])
        adjustments = pool.submit(read, 'tushare.cn.stock.adj_factor', dates[0], dates[-1])
        daily = prices.result()
        factors = {day_string(r['trade_date']): number(r.get('adj_factor')) for r in adjustments.result()}
    base = factors.get(day)
    if not base or base <= 0:
        warnings.append('所选日复权因子缺失，日 K 全部显示不复权价格。')
    bars = []
    for r in sorted(daily, key=lambda r: day_string(r['trade_date'])):
        d = day_string(r['trade_date'])
        if d not in dates:
            continue
        factor = factors.get(d)
        ratio = factor/base if base and base > 0 and factor and factor > 0 else (1 if not base or base <= 0 else None)
        if ratio is None:
            warnings.append(f'{d} 复权因子缺失，该日 K 线留空。')
        bars.append(dict(time=d, **{k: (number(r.get(k))*ratio if number(r.get(k)) is not None and ratio is not None else None)
                                      for k in ('open', 'high', 'low', 'close')},
                         volume=number(r.get('vol')), amount=number(r.get('amount'))))
    return dict(day=day, symbol=symbol, daily=bars, dates=dates, adjusted=bool(base and base > 0), warnings=warnings)
