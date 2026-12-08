"""Native HTTP + native worker integration; synthetic data, no running services changed."""
import argparse
import hashlib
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
            synthetic=dict(executable=str(args.worker.resolve()), args=[str(fixture)], revision='synthetic-v1', resumable=True, readiness=True, sha256=hashlib.sha256(args.worker.read_bytes()).hexdigest(), source=dict(root=str(root), files=['fixture.json']), report=dict(name='=合成回测', source='demo', frequency='1d'))))))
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
                artifact = request(path + '/artifact')
                assert artifact['executable']['sha256'] == hashlib.sha256(args.worker.read_bytes()).hexdigest()
                assert artifact['files'][0]['path'] == 'fixture.json'
                assert artifact['files'][0]['sha256'] == hashlib.sha256(fixture.read_bytes()).hexdigest()
                assert artifact['source_build_verified'] is False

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
                assert web_job['name'] == '=合成回测' and web_job['source'] == 'demo'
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
                # Read the XLSX container with Python's standard library, independently of the writer.
                from io import BytesIO
                from zipfile import ZipFile
                from xml.etree import ElementTree as ET
                from math import isclose
                with urlopen(base + web_path + '/export.xlsx', timeout=30) as response:
                    assert response.headers['Content-Type'].startswith('application/vnd.openxmlformats')
                    content = response.read()
                ns = {'x': 'http://schemas.openxmlformats.org/spreadsheetml/2006/main'}
                with ZipFile(BytesIO(content)) as z:
                    names = [e.attrib['name'] for e in ET.fromstring(z.read('xl/workbook.xml')).findall('x:sheets/x:sheet', ns)]
                    assert names == ['回测信息','绩效指标','账户摘要','净值曲线','成交明细','历史持仓','运行日志'], names
                    strings = [''.join(e.itertext()) for e in ET.fromstring(z.read('xl/sharedStrings.xml'))]
                    def sheet(index):
                        xml = ET.fromstring(z.read(f'xl/worksheets/sheet{index}.xml'))
                        assert not xml.findall('.//x:f', ns), 'user text must never become an Excel formula'
                        output = []
                        for row in xml.findall('x:sheetData/x:row', ns):
                            cells = {}
                            for c in row:
                                v = c.find('x:v', ns)
                                if v is not None:
                                    cells[''.join(ch for ch in c.attrib['r'] if ch.isalpha())] = strings[int(v.text)] if c.get('t') == 's' else float(v.text)
                            output.append(cells)
                        return output
                    assert sheet(1)[1]['B'] == '=合成回测'
                    assert sheet(1)[2]['B'] == '2020-01-01'
                    assert sheet(1)[3]['B'] == rows[-1][1]['day']
                    trades = sheet(5)[1:]
                    assert len(trades) == len(reference['trades'])
                    for actual, expected in zip(trades, reference['trades']):
                        assert actual['C'] == expected['symbol'] and actual['K'] == expected['order_id'] and actual['L'] == expected['id']
                        assert actual['A'] == expected['timestamp'][:10]
                        assert isclose(actual['H'], float(expected['price']) * float(expected['quantity']), rel_tol=1e-12)
                        assert isclose(actual['I'], sum(float(v) for v in expected['fees'].values()), abs_tol=1e-9)
                    assert len(sheet(6))-1 == sum(max(1,len(d['positions'])) for d in reference['position_history'])
                    assert len(sheet(4))-1 == 2000
                    account = report['account']
                    for actual,key in zip(sheet(3)[1:],['initial_cash','available_cash','market_value','equity','realized_pnl','unrealized_pnl','total_pnl','total_fees','net_value']):
                        assert isclose(actual['B'],float(account[key]),rel_tol=1e-12), key
                    assert isclose(sheet(2)[1]['O'], report['performance']['trade_win_rate'],rel_tol=1e-12)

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
                # Restore a five-day task and append seven days using its original worker.
                fixture.write_text(json.dumps(dict(rows=rows[:5], symbols=['000001.SZ'])))
                continuation = request('/api/native/runs', {'program':'synthetic','parameters':{'end':'2020-01-05'}})
                continuation_path = '/api/native/runs/' + continuation['id']
                def continuation_done():
                    value=request(continuation_path)
                    assert value['status'] != 'failed', value
                    return value if value['status']=='completed' else None
                wait_until(continuation_done)
                task_dir = root / 'jobs' / continuation['id'] / 'task'
                saved = {p.name:p.read_bytes() for p in (task_dir/'days').glob('*.json')}
                assert len(saved)==5
                # Append input days and revise already-consumed upstream history.
                # Resume must preserve committed results, not police source revisions.
                changed_rows = json.loads(json.dumps(rows))
                for field in ['open', 'close', 'vwap']:
                    changed_rows[0][1][field] = str(float(changed_rows[0][1][field]) + 100)
                fixture.write_text(json.dumps(dict(rows=changed_rows, symbols=['000001.SZ'])))
                def advance(_):
                    try:return request(continuation_path+'/resume', {'end':'2020-01-12'})
                    except HTTPError as e:
                        assert e.code==409
                        return None
                with ThreadPoolExecutor(max_workers=2) as workers:
                    list(workers.map(advance,range(2)))
                resumed=wait_until(continuation_done)
                fixture.write_text(json.dumps(dict(rows=rows, symbols=['000001.SZ'])))
                assert resumed['resume_count']==1
                assert resumed['runtime']['execution_mode']=='resume'
                assert resumed['runtime']['progress']['completed']==12
                assert all((task_dir/'days'/name).read_bytes()==data for name,data in saved.items())
                full_dir=root/'jobs'/job['id']/'task/days'
                assert all(p.read_bytes()==(full_dir/p.name).read_bytes() for p in (task_dir/'days').glob('*.json'))
                assert request(continuation_path+'/resume', {'end':'2020-01-12'})['resume_count']==1
                for body in [{'end':'2020-01-04'},{'end':'2020-01-13','initial_cash':'1'}]:
                    try:
                        request(continuation_path+'/resume', body)
                        raise AssertionError('invalid continuation accepted')
                    except HTTPError as e:assert e.code in (409,422)
                worker_copy=root/'jobs'/continuation['id']/'artifact/worker'
                original_worker=worker_copy.read_bytes()
                worker_copy.write_bytes(original_worker+b'changed')
                try:
                    request(continuation_path+'/resume', {'end':'2020-01-13'})
                    raise AssertionError('changed executable accepted')
                except HTTPError as e:assert e.code==409
                worker_copy.write_bytes(original_worker)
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
                with urlopen(base + enriched_path + '/export.xlsx', timeout=30) as response:
                    with ZipFile(BytesIO(response.read())) as z:
                        shared = z.read('xl/sharedStrings.xml').decode()
                        assert '旧名称' in shared and '新名称' in shared and 'SYNTHETIC' in shared
                        equity = ET.fromstring(z.read('xl/worksheets/sheet4.xml'))
                        assert float(equity.find(".//x:c[@r='D2']/x:v", ns).text) == 1.01
                assert request(web_path)['result'] == report, 'new context must not change earlier jobs'
                try:
                    urlopen(base + '/api/runs/' + again['id'] + '/export.xlsx')
                    raise AssertionError('cancelled task exported')
                except HTTPError as e:
                    assert e.code == 409

                # New snapshots may contain corrected old metadata, but cannot rewrite history.
                initial = json.loads(json.dumps(context))
                initial['end'] = '2020-01-05'
                initial['benchmark']['closes'] = {k:v for k,v in closes.items() if k <= initial['end']}
                extension = json.loads(json.dumps(context))
                extension['end'] = '2020-01-30'
                extension['names'] = [dict(ts_code='000001.SZ', name='续跑名称', start_date='2019-01-01', end_date=None)]
                extension['benchmark']['closes']['2020-01-02'] = '999'
                fixture.write_text(json.dumps(dict(rows=rows, symbols=['000001.SZ'], report_context=initial, resume_report_context=extension, missing_days=['2020-01-22'])))
                extended = request('/api/native/runs', {'program':'synthetic', 'parameters':{'end':'2020-01-05'}})
                native_path = '/api/native/runs/' + extended['id']
                report_path = '/api/runs/' + extended['id']
                def extension_done():
                    job = request(native_path)
                    assert job['status'] != 'failed', job
                    return job if job['status'] == 'completed' else None
                wait_until(extension_done)
                old_curve = request(report_path)['result']['equity_curve']
                old_trades = request(report_path+'/details/trades?start=2020-01-01&end=2020-01-05')['items']
                task_dir = root/'jobs'/extended['id']/'task'
                snapshot_bytes = (task_dir/'report-context.json').read_bytes()
                old_chunks = {p.name:p.read_bytes() for p in (task_dir/'days').glob('*.json')}
                receipt_path = task_dir/'completion.json'
                receipt_bytes = receipt_path.read_bytes()
                receipt = json.loads(receipt_bytes)
                receipt.pop('report_context_resume_version')
                receipt_path.write_text(json.dumps(receipt))
                try:
                    request(native_path+'/resume', {'end':'2020-01-12'})
                    raise AssertionError('legacy worker with stale report context accepted')
                except HTTPError as e: assert e.code == 409
                receipt_path.write_bytes(receipt_bytes)
                request(native_path+'/resume', {'end':'2020-01-12'})
                wait_until(extension_done)
                extended_result = request(report_path)['result']
                assert len(extended_result['equity_curve']) == 12
                assert extended_result['equity_curve'][:5] == old_curve
                assert request(report_path+'/details/trades?start=2020-01-01&end=2020-01-05')['items'] == old_trades
                detail = request(report_path+'/details/trades?start=2020-01-06&end=2020-01-12')
                assert detail['items'] and all(r['name']=='续跑名称' for r in detail['items'])
                assert (task_dir/'report-context.json').read_bytes() == snapshot_bytes
                assert all((task_dir/'days'/name).read_bytes()==value for name,value in old_chunks.items())
                assert (task_dir/'report-contexts/2020-01-06.json').exists()
                (task_dir/'web-report.sqlite').unlink()
                assert request(report_path)['result'] == extended_result, 'snapshot-aware rebuild changed history'
                request(native_path+'/resume', {'end':'2020-01-15'})
                wait_until(extension_done)
                repeated = request(report_path)['result']
                assert len(repeated['equity_curve']) == 15
                assert repeated['equity_curve'][:12] == extended_result['equity_curve']
                assert (task_dir/'report-contexts/2020-01-13.json').exists()
                (task_dir/'web-report.sqlite').unlink()
                assert request(report_path)['result'] == repeated

                assert request(report_path+'/details/trades?start=2020-01-01&end=2020-01-05')['items'] == old_trades

                # A simulated account owns copies, not aliases into the original report.
                source_paths = list((task_dir/'days').glob('*.json')) + [task_dir/'checkpoint.qsr', task_dir/'report-context.json', task_dir.parent/'job.json']
                original_source = {p:p.read_bytes() for p in source_paths}
                simulation = request('/api/native/simulations', {'source_run':extended['id'], 'name':'接续模拟盘', 'end':'2020-01-18'})
                sim_id = simulation['id']
                sim_api = '/api/native/simulations/' + sim_id
                assert sim_id != extended['id'] and simulation['kind'] == 'simulation'
                def simulation_done():
                    job = request(sim_api)
                    assert job['status'] != 'failed', job
                    return job if job['status'] == 'completed' else None
                wait_until(simulation_done)
                sim_task = root/'jobs'/sim_id/'task'
                sim_result = request('/api/runs/'+sim_id)['result']
                assert len(sim_result['equity_curve']) == 18
                assert sim_result['equity_curve'][:15] == repeated['equity_curve']
                assert all(p.read_bytes()==contents for p,contents in original_source.items())
                assert (sim_task/'days/2020-01-01.json').stat().st_ino != (task_dir/'days/2020-01-01.json').stat().st_ino
                assert all(j['id'] != sim_id for j in request('/api/native/runs')['items'])
                assert [j['id'] for j in request('/api/native/simulations')['items']] == [sim_id]
                request(sim_api+'/update', {'end':'2020-01-20'})
                wait_until(simulation_done)
                current = request('/api/runs/'+sim_id)['result']
                assert len(current['equity_curve']) == 20
                for file in sorted((sim_task/'days').glob('*.json')):
                    actual = json.loads(file.read_bytes()); actual.pop('report_context',None)
                    expected = json.loads((root/'jobs'/job['id']/'task/days'/file.name).read_bytes())
                    assert actual == expected, file.name
                count = request(sim_api)['resume_count']
                request(sim_api+'/update', {'end':'2020-01-20'})
                assert request(sim_api)['resume_count'] == count
                assert all(p.read_bytes()==contents for p,contents in original_source.items())
                assert (sim_task/'artifact').exists() is False
                (sim_task/'web-report.sqlite').unlink()
                assert request('/api/runs/'+sim_id)['result'] == current
                for payload in [dict(source_run=again['id'],name='bad',end='2030-01-01'),
                                dict(source_run=sim_id,name='nested',end='2030-01-01'),
                                dict(source_run=extended['id'],name='backward',end='2020-01-01')]:
                    try:
                        request('/api/native/simulations',payload)
                        raise AssertionError('invalid simulation source/target accepted')
                    except HTTPError as e: assert e.code == 409
                try:
                    request('/api/native/simulations/'+extended['id'])
                    raise AssertionError('backtest exposed as simulation')
                except HTTPError as e: assert e.code == 404
                assert request('/api/native/simulations')['total'] == 1
                request(sim_api+'/update-latest', {'through':'2020-01-24'})
                wait_until(simulation_done)
                assert len(request('/api/runs/'+sim_id)['result']['equity_curve']) == 21
                waiting = request(sim_api)
                assert waiting['data_readiness']['state'] == 'waiting_data'
                assert waiting['data_readiness']['report']['days'][1]['missing']
                probe_input = json.loads((sim_task.parent/'checks'/waiting['data_readiness']['check_id']/'request.json').read_text())
                last_snapshot = sim_task/'days'/f"{probe_input['after']}.json"
                assert probe_input['positions'] == json.loads(last_snapshot.read_text())['position_history']['positions']
                latest_snapshot = sim_task/'days'/'2020-01-21.json'
                saved_snapshot = latest_snapshot.read_bytes()
                broken_snapshot = json.loads(saved_snapshot)
                broken_snapshot.pop('position_history')
                latest_snapshot.write_text(json.dumps(broken_snapshot))
                try:
                    try:
                        request(sim_api+'/update-latest', {'through':'2020-01-24'})
                        raise AssertionError('missing holdings accepted as empty account')
                    except HTTPError as e: assert e.code == 409
                finally:
                    latest_snapshot.write_bytes(saved_snapshot)

                checkpoint_bytes = (sim_task/'checkpoint.qsr').read_bytes()
                request(sim_api+'/update-latest', {'through':'2020-01-24'})
                assert (sim_task/'checkpoint.qsr').read_bytes() == checkpoint_bytes
                current = request('/api/runs/'+sim_id)['result']
                request(sim_api+'/settings', {'automatic':True,'time':'00:00'})

                server.terminate()
                server.wait(timeout=10)
                server = subprocess.Popen([str(args.server.resolve()), str(config)], env=env, stdout=log, stderr=log)
                wait_until(ready)
                assert request(sim_api)['status'] == 'completed'
                assert request('/api/native/simulations')['items'][0]['source_run'] == extended['id']
                assert request('/api/runs/'+sim_id)['result'] == current

                wait_until(lambda: request(sim_api).get('next_check_at',0)>0, timeout=45)
                wait_until(lambda: request(sim_api).get('data_readiness',{}).get('report',{}).get('through') != '2020-01-24', timeout=45)
                assert request(sim_api)['data_readiness']['state'] == 'waiting_data'
                assert request('/api/runs/'+sim_id)['result'] == current
                request(sim_api+'/settings', {'automatic':False,'time':'18:30'})
                auto_created = request('/api/native/simulations', {'source_run':extended['id'], 'name':'创建即检查最新'})
                assert auto_created['data_readiness']['state'] == 'waiting_data'
                assert auto_created['status'] == 'completed'
                try:
                    request(sim_api+'/update-latest', {'through':'9999-01-01'})
                    raise AssertionError('future date accepted')
                except HTTPError as e: assert e.code == 409

                print('PASS native HTTP: live paging, concurrent health, completion, immediate cancel, immutable history, Web report parity, XLSX sheets/financial cells/formula safety, checkpoint continuation/idempotency, independent simulated accounts/restart, readiness gaps/scheduling and index rebuild')
            finally:
                server.terminate()
                server.wait(timeout=10)


if __name__ == '__main__':
    main()
