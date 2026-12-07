"""Native HTTP + native worker integration; synthetic data, no running services changed."""
import argparse
from datetime import date, timedelta
import json
from pathlib import Path
import socket
import subprocess
import tempfile
import time
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--server', required=True, type=Path)
    parser.add_argument('--worker', required=True, type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='qs-native-http-') as tmp:
        root = Path(tmp)
        rows = []
        for i in range(2000):
            day = str(date(2020, 1, 1) + timedelta(days=i))
            rows.append(['000001.SZ', dict(day=day, open='10', close='10.1', volume='100000',
                upper='11', lower='9', ratio='1', vwap='10.05')])
        fixture = root / 'fixture.json'
        fixture.write_text(json.dumps(dict(rows=rows, symbols=['000001.SZ'])))
        config = root / 'config.json'
        config.write_text(json.dumps(dict(root=str(root / 'jobs'), programs=dict(
            synthetic=dict(executable=str(args.worker.resolve()), args=[str(fixture)], revision='synthetic-v1', report=dict(name='合成回测', source='demo', frequency='1d'))))))
        # Reserve a free loopback port for this isolated test service.
        with socket.socket() as sock:
            sock.bind(('127.0.0.1', 0))
            port = sock.getsockname()[1]
        import os
        env = dict(os.environ, QS_NATIVE_PORT=str(port))
        with (root / 'server.log').open('w+') as log:
            server = subprocess.Popen([str(args.server.resolve()), str(config)], env=env,
                                      stdout=log, stderr=log)
            base = f'http://127.0.0.1:{port}'
            def request(path, body=None):
                data = None if body is None else json.dumps(body).encode()
                with urlopen(Request(base + path, data=data, headers={'Content-Type': 'application/json'}), timeout=5) as response:
                    return json.load(response)
            def wait_until(fn, timeout=60):
                deadline = time.monotonic() + timeout
                while time.monotonic() < deadline:
                    value = fn()
                    if value:
                        return value
                    time.sleep(.02)
                raise AssertionError('timeout')
            def ready():
                try:
                    return request('/health')
                except (URLError, OSError):
                    if server.poll() is not None:
                        log.seek(0)
                        raise AssertionError(log.read())
                    return None
            try:
                wait_until(ready)
                job = request('/api/native/runs', {'program': 'synthetic'})
                path = '/api/native/runs/' + job['id']
                def first_day():
                    job = request(path)
                    assert job['status'] not in ('failed', 'interrupted'), job
                    return job if (job.get('runtime') or {}).get('last_completed_date') else None
                live = wait_until(first_day)
                assert live['status'] == 'running', live
                page = request(path + '/details/trades?date=2020-01-01&offset=0&limit=1')
                assert page['total'] == 1 and len(page['items']) == 1, page
                assert request('/health')['backend'] == 'rust'
                web_path = '/api/runs/' + job['id']
                live_web = request(web_path)
                assert live_web['preview']['equity_curve']
                assert live_web['live_trade_totals'], live_web
                assert request(web_path + '/details/trades?page_size=1')['total'] >= 1
                def completed():
                    job = request(path)
                    assert job['status'] != 'failed', job
                    return job if job['status'] == 'completed' else None
                wait_until(completed)
                index = request('/api/native/runs?limit=1')
                assert index['total'] == 1 and index['items'][0]['id'] == job['id']
                result = request(path + '/result')
                assert result['counts']['sessions'] == 2000, result['counts']
                assert len(result['days']) == 2000
                web_job = request(web_path)
                assert web_job['name'] == '合成回测' and web_job['source'] == 'demo'
                assert isinstance(web_job['created_at'], str) and 'T' in web_job['created_at']
                from concurrent.futures import ThreadPoolExecutor
                with ThreadPoolExecutor(max_workers=4) as readers:
                    summaries = list(readers.map(lambda _: request(web_path)['result'], range(4)))
                assert all(r == summaries[0] for r in summaries)
                report = summaries[0]
                assert report['lazy_details'] and report['metrics']['trading_days'] == 2000
                reference_path = root / 'reference.json'
                subprocess.run([str(args.worker.resolve()), str(fixture), str(reference_path)], check=True, timeout=60)
                reference = json.loads(reference_path.read_text())
                assert report['equity_curve'] == reference['equity_curve']
                import runpy
                from math import isclose
                calculate = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'src/quantstone_backtest/performance.py'))['performance_metrics']
                expected_metrics = calculate(reference['equity_curve'], reference['trades'])
                assert report['performance'].keys() == expected_metrics.keys()
                for key, expected in expected_metrics.items():
                    actual = report['performance'][key]
                    assert actual is None if expected is None else isclose(actual, expected, rel_tol=1e-9, abs_tol=1e-10), (key, actual, expected)
                for section, key, field in [('trades', 'trades', 'timestamp'), ('positions', 'position_history', 'date'), ('logs', 'logs', 'time')]:
                    expected = [r for r in reference[key] if r[field][:10] == '2020-01-02']
                    data = request(web_path + f'/details/{section}?start=2020-01-02&end=2020-01-02&page_size=200')
                    assert data['items'] == expected, section
                page = request(web_path + '/details/trades?page=999999&page_size=30')
                assert page['page'] == page['pages'] and page['total'] == len(reference['trades'])
                index_path = root / 'jobs' / job['id'] / 'task' / 'web-report.sqlite'
                index_path.unlink()
                rebuilt = request(web_path)['result']
                assert rebuilt == report, 'derived index must be rebuildable'
                before = (root / 'jobs' / job['id'] / 'task' / result['days'][0]).read_bytes()
                again = request('/api/native/runs', {'program': 'synthetic'})
                cancel_path = '/api/native/runs/' + again['id']
                assert request(cancel_path + '/cancel', {})['status'] == 'cancelling'
                def cancelled():
                    job = request(cancel_path)
                    assert job['status'] not in ('failed', 'completed'), job
                    return job if job['status'] == 'cancelled' else None
                stopped = wait_until(cancelled)
                assert stopped['runtime']['progress']['completed'] < 2000
                assert (root / 'jobs' / job['id'] / 'task' / result['days'][0]).read_bytes() == before
                closes = {'2019-12-31': '100'}
                closes.update({r[1]['day']: str(101 + i) for i, r in enumerate(rows)})
                context = dict(schema_version=1, start='2020-01-01', end=rows[-1][1]['day'], datasets=['synthetic'],
                    benchmark=dict(symbol='SYNTHETIC', base_date='2019-12-31', base_close='100', closes=closes),
                    names=[dict(ts_code='000001.SZ', name='旧名称', start_date='2019-01-01', end_date='2020-01-02'),
                           dict(ts_code='000001.SZ', name='新名称', start_date='2020-01-03', end_date=None)])
                fixture.write_text(json.dumps(dict(rows=rows, symbols=['000001.SZ'], report_context=context)))
                enriched = request('/api/native/runs', {'program': 'synthetic'})
                enriched_path = '/api/runs/' + enriched['id']
                def enriched_done():
                    job = request('/api/native/runs/' + enriched['id'])
                    assert job['status'] != 'failed', job
                    return job if job['status'] == 'completed' else None
                wait_until(enriched_done)
                enriched_result = request(enriched_path)['result']
                assert float(enriched_result['equity_curve'][0]['benchmark_net_value']) == 1.01
                assert 'alpha' in enriched_result['performance']
                assert enriched_result['benchmark']['symbol'] == 'SYNTHETIC'
                for day, name in [('2020-01-02','旧名称'), ('2020-01-03','新名称')]:
                    detail = request(enriched_path + f'/details/trades?start={day}&end={day}')
                    assert detail['items'] and all(r['name'] == name for r in detail['items'])
                assert request(web_path)['result'] == report, 'new context must not change earlier jobs'
                print('PASS native HTTP: live paging, concurrent health, completion, immediate cancel, immutable history, Web report parity and index rebuild')
            finally:
                server.terminate()
                server.wait(timeout=10)


if __name__ == '__main__':
    main()
