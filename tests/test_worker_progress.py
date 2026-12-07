import pytest

from quantstone_backtest.config import RunConfig
from quantstone_backtest.storage import write_json
from quantstone_backtest import worker


@pytest.mark.parametrize('fail_result', [False, True])
def test_finalization_is_reported_and_finished_requires_saved_result(tmp_path, monkeypatch, fail_result):
    config = RunConfig(strategy='def handle_bar(context): pass', start='2026-11-02', end='2026-11-03')
    write_json(tmp_path / 'config.json', config.model_dump(mode='json'))
    original = worker.write_json
    updates = []
    def capture(path, value, **kwargs):
        if path.name == 'result.json' and fail_result:
            raise OSError('write failed')
        if path.name == 'progress.json':
            if value['stage'] == 'finished':
                assert (tmp_path / 'result.json').is_file()
            updates.append(dict(value))
        return original(path, value, **kwargs)
    monkeypatch.setattr(worker, 'write_json', capture)
    if fail_result:
        with pytest.raises(OSError, match='write failed'):
            worker.run(tmp_path)
    else:
        worker.run(tmp_path)
    stages = [v['stage'] for v in updates]
    assert stages.index('checkpoint') < stages.index('finalizing') < stages.index('saving')
    assert ('finished' in stages) == (not fail_result)
    finishing = [v for v in updates if v['stage'] in ('checkpoint', 'finalizing', 'saving', 'finished')]
    assert len({v['replay_seconds'] for v in finishing}) == 1
    assert finishing[-1]['finalization_seconds'] >= finishing[0]['finalization_seconds']

    if not fail_result:
        assert set(updates[-1]['finalization_details']) == {
            'checkpoint_seconds', 'report_seconds', 'enrichment_seconds', 'write_seconds'}
        assert all(v >= 0 for v in updates[-1]['finalization_details'].values())
