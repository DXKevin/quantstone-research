"""Trusted local worker checkpoints; never accept uploaded pickle data."""
from __future__ import annotations

from collections import defaultdict
import hashlib
import json
import os
from pathlib import Path
import random
from decimal import Decimal
import sys
from uuid import uuid4

import cloudpickle
import pickle
import struct


def identity_parts(config):
    values = config.model_dump(mode="json", exclude={
        "name", "end", "strategy_id", "simulation_id", "simulation_next_after",
    })
    code = b"".join((Path(__file__).parent / name).read_bytes() for name in (
        "engine.py", "account.py", "matching.py", "native_orders.py", "native_engine.py", "native_market.py", "models.py", "checkpoints.py",
        "data.py", "demand_data.py", "config.py", "strategy_modules.py", "security_names.py", "data_quality.py", "shared_data.py",
    ))
    from .strategy_modules import modules_fingerprint
    from .native_engine import backend_fingerprint
    return {"配置或策略代码": hashlib.sha256(json.dumps(values, sort_keys=True).encode()).hexdigest(),
            "引擎实现": hashlib.sha256(code).hexdigest(), "原生内核": backend_fingerprint(),
            "策略辅助模块": modules_fingerprint().hex(), "Python环境": sys.version}


def identity(config):
    return hashlib.sha256(json.dumps(identity_parts(config), sort_keys=True).encode()).hexdigest()


def validate_strategy_state(engine):
    import io
    import socket
    import types
    seen = set()
    def visit(value):
        if id(value) in seen:
            return
        seen.add(id(value))
        if isinstance(value, (io.IOBase, socket.socket, types.GeneratorType, types.CoroutineType)):
            raise TypeError(f"策略持有不可恢复的资源：{type(value).__name__}")
        if isinstance(value, types.ModuleType):
            return
        if isinstance(value, types.FunctionType):
            for cell in value.__closure__ or ():
                try:
                    visit(cell.cell_contents)
                except ValueError:
                    pass
            return
        if isinstance(value, dict):
            for key, item in value.items():
                if key not in {"__builtins__", "_engine"}:
                    visit(item)
        elif isinstance(value, (list, tuple, set, frozenset)):
            for item in value:
                visit(item)
        elif hasattr(value, "__dict__"):
            visit(vars(value))
    visit(vars(engine.context))
    visit(getattr(engine.strategy, "_namespace", {}))


# One portable file: version header, Python execution state, then Rust
# audit sections streamed by Rust. Existing copyfile-based simulations still
# copy a complete checkpoint, without sidecar paths into another run.
_BUNDLE_MAGIC = b"QSCP2\x00\r\n"
_U64 = struct.Struct("<Q")


class _StatePickler(cloudpickle.CloudPickler):
    def __init__(self, stream):
        super().__init__(stream)
        from .native_engine import Runtime
        self.runtime_type = Runtime
        self.runtimes = []
        self.references = {}

    def persistent_id(self, obj):
        if not isinstance(obj, self.runtime_type):
            return None
        key = id(obj)
        if key not in self.references:
            self.references[key] = ("rust-runtime-v1", len(self.runtimes), obj.kernel.state_dump())
            self.runtimes.append(obj)
        return self.references[key]


class _StateUnpickler(pickle.Unpickler):
    def __init__(self, stream, path, sections):
        super().__init__(stream)
        self.path, self.sections, self.runtimes = path, sections, {}

    def persistent_load(self, reference):
        kind, index, state = reference
        if kind != "rust-runtime-v1" or not 0 <= index < len(self.sections):
            raise ValueError("检查点原生状态引用损坏")
        if index not in self.runtimes:
            from .native_engine import Runtime, kernel_module
            module = kernel_module()
            if module is None:
                raise ValueError("恢复 Rust 检查点需要原生内核")
            runtime = Runtime.__new__(Runtime)
            offset, length = self.sections[index]
            runtime.kernel = module.Kernel.restore_section(state, str(self.path), offset, length)
            self.runtimes[index] = runtime
        return self.runtimes[index]


def _read_payload(path):
    with path.open("rb") as stream:
        if stream.read(len(_BUNDLE_MAGIC)) != _BUNDLE_MAGIC:
            stream.seek(0)
            return cloudpickle.load(stream)  # historical trusted local checkpoints
        def number():
            data = stream.read(_U64.size)
            if len(data) != _U64.size:
                raise ValueError("检查点区段头不完整")
            return _U64.unpack(data)[0]
        state_size = number()
        count = number()
        start = stream.tell()
        size = os.fstat(stream.fileno()).st_size
        if state_size > size - start or count > (size - start - state_size) // _U64.size:
            raise ValueError("检查点区段长度非法")
        stream.seek(start + state_size)
        sections = []
        for _ in range(count):
            length = number()
            offset = stream.tell()
            if length > size - offset:
                raise ValueError("检查点审计区段不完整")
            sections.append((offset, length))
            stream.seek(length, 1)
        if stream.tell() != size:
            raise ValueError("检查点包含未声明区段")
        stream.seek(start)
        payload = _StateUnpickler(stream, path, sections).load()
        if stream.tell() != start + state_size:
            raise ValueError("检查点执行状态长度不一致")
        return payload


def save_checkpoint(path, engine, config):
    validate_strategy_state(engine)
    transient = ("events", "clock_closes", "adjustments", "bars", "initial_bars",
                 "data_loader", "benchmark_loader", "progress", "warning_sink", "live_update")
    saved = {key: getattr(engine, key) for key in transient}
    temporary = path.with_name(f".{path.name}.{uuid4().hex}.tmp")
    try:
        for key in transient:
            setattr(engine, key, None)
        payload = {"identity_parts": identity_parts(config), "identity": identity(config), "engine": engine, "random": random.getstate()}
        numpy = sys.modules.get("numpy")
        if numpy is not None:
            payload["numpy_random"] = numpy.random.get_state()
        with temporary.open("wb") as stream:
            stream.write(_BUNDLE_MAGIC + _U64.pack(0) + _U64.pack(0))
            start = stream.tell()
            pickler = _StatePickler(stream)
            pickler.dump(payload)
            state_size = stream.tell() - start
            stream.seek(len(_BUNDLE_MAGIC))
            stream.write(_U64.pack(state_size) + _U64.pack(len(pickler.runtimes)))
        for runtime in pickler.runtimes:
            runtime.kernel.append_audit(str(temporary))
        with temporary.open("rb") as stream:
            os.fsync(stream.fileno())
        os.replace(temporary, path)
    finally:
        for key, value in saved.items():
            setattr(engine, key, value)
        temporary.unlink(missing_ok=True)


def restore_checkpoint(path, config, data, progress, next_after, prepare=None):
    if not path.exists():
        return None
    from .strategy_modules import configure_strategy_imports
    configure_strategy_imports()
    payload = _read_payload(path)
    if payload["identity"] != identity(config):
        old = payload.get("identity_parts")
        changed = [key for key, value in identity_parts(config).items() if not old or old.get(key) != value]
        reason = "、".join(changed) if old else "旧版检查点，无法核对兼容性"
        raise ValueError(f"检查点不兼容：{reason}")
    engine = payload["engine"]
    namespace = getattr(engine.strategy, "_namespace", None)
    if namespace is not None:
        from types import FunctionType
        functions = [value for value in namespace.values()
                     if isinstance(value, FunctionType) and value.__module__ == "quantstone_strategy"]
        for function in functions:
            function.__globals__.update(namespace)
        if functions:
            engine.strategy._namespace = functions[0].__globals__
    if engine.now.date() > next_after:
        return None
    if prepare is not None:
        prepare()
    # All objects below are runtime-only; account/order/context references stay intact.
    engine.sessions = [day for day in data.bundle.sessions if day > engine.now.date()]
    if not engine.sessions:
        return None
    engine.end = config.end
    engine.events = defaultdict(lambda: defaultdict(lambda: {"open": {}, "close": []}))
    engine.adjustments = defaultdict(dict)
    engine.clock_closes = set()
    engine.bars, engine.initial_bars = [], []
    engine.data_loader, engine.benchmark_loader, engine.progress = data.load, data.load_benchmark, progress
    engine.finishing = False
    engine.live_update = lambda: None
    engine.warning_sink = lambda message, stamp: engine.warnings.append({"time": stamp.isoformat(), "message": message})
    data.incremental_symbols = set(engine.loaded_symbols)
    data.history_start = config.start
    if engine.native_market is not None:
        if data.native_market is None:
            raise ValueError("日线原生检查点需要 Rust 行情缓存")
        if hasattr(engine.native_market, "resume_into"):
            engine.native_market = engine.native_market.resume_into(data.native_market)
        else:
            engine.native_market.extend(data.native_market, engine.now.date())
        data.native_market = engine.native_market
    if engine.native_market is None:
        for symbol in sorted(engine.loaded_symbols):
            engine.ingest([bar for bar in data.load(symbol) if bar.end > engine.now])
    if engine.benchmark_symbol:
        engine.benchmark_closes.update({row["date"]: Decimal(row["close"])
                                       for row in data.load_benchmark(engine.benchmark_symbol)})
    random.setstate(payload["random"])
    if "numpy_random" in payload:
        import numpy
        numpy.random.set_state(payload["numpy_random"])
    return engine
