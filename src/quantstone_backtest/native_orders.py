"""In-process Rust scheduling, with an explicit Python reference backend.

No subprocess/JSON per bar. The index is disposable and rebuilt from accepted
orders when loading a checkpoint. It never owns cash, prices or audit history.
"""
import ctypes as C
import os
from pathlib import Path
import sys


def _library():
    mode = os.environ.get("QUANTSTONE_BACKTEST_BACKEND", "auto")
    if mode not in ("auto", "python", "rust"):
        raise ValueError("QUANTSTONE_BACKTEST_BACKEND must be auto, python or rust")
    if mode == "python":
        return None
    path = Path(os.environ.get("QUANTSTONE_BACKTEST_LIBRARY",
                str(Path(sys.prefix) / "lib/libquantstone_backtest_engine.so")))
    if not path.exists():
        if mode == "rust":
            raise RuntimeError(f"Rust 回测调度库未安装：{path}")
        return None
    lib = C.CDLL(str(path))
    lib.qs_orders_new.restype = C.c_void_p
    lib.qs_orders_free.argtypes = [C.c_void_p]
    lib.qs_orders_free.restype = None
    lib.qs_orders_add.argtypes = [C.c_void_p, C.c_uint64, C.c_uint64, C.c_uint8]
    lib.qs_orders_add.restype = None
    lib.qs_orders_remove.argtypes = [C.c_void_p, C.c_uint64]
    lib.qs_orders_remove.restype = None
    lib.qs_orders_select.argtypes = [C.c_void_p, C.c_uint64, C.c_uint8, C.POINTER(C.c_uint64), C.c_size_t]
    lib.qs_orders_select.restype = C.c_size_t
    return lib


class ActiveOrders:
    def __init__(self):
        self.lib = _library()
        self.pointer = self.lib.qs_orders_new() if self.lib else None
        self.symbols = {}
        self.entries = {}
        self.buffer = (C.c_uint64 * 512)()

    def __del__(self):
        if getattr(self, "pointer", None):
            self.lib.qs_orders_free(self.pointer)
            self.pointer = None

    def add(self, order):
        key = int(order.id[1:])
        symbol = self.symbols.setdefault(order.symbol, len(self.symbols) + 1)
        kind = 1 if order.price_type == "open" else 2
        self.entries[key] = order
        if self.lib:
            self.lib.qs_orders_add(self.pointer, key, symbol, kind)

    def remove(self, order):
        key = int(order.id[1:])
        self.entries.pop(key, None)
        if self.lib:
            self.lib.qs_orders_remove(self.pointer, key)

    def select(self, symbol=None, price_type=None):
        if symbol is not None and symbol not in self.symbols:
            return []
        if not self.lib:
            return [o for o in self.entries.values()
                    if (symbol is None or o.symbol == symbol)
                    and (price_type is None or o.price_type == price_type)]
        size = len(self.entries)
        if size > len(self.buffer):
            self.buffer = (C.c_uint64 * (size * 2))()
        count = self.lib.qs_orders_select(self.pointer, self.symbols.get(symbol, 0),
                    0 if price_type is None else (1 if price_type == "open" else 2),
                    self.buffer, len(self.buffer))
        return [self.entries[self.buffer[i]] for i in range(count)]
