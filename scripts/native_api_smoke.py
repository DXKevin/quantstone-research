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
            synthetic=dict(executable=str(args.worker.resolve()), args=[str(fixture)], revision='synthetic-v1')))))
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
                print('PASS native HTTP: live paging, concurrent health, completion, immediate cancel, immutable history')
            finally:
                server.terminate()
                server.wait(timeout=10)


if __name__ == '__main__':
    main()
