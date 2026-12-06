"""Reproduce the tiny, dependency-free ONNX Add fixture. No model download."""

from hashlib import sha256
from pathlib import Path
from struct import pack


def varint(value):
    result = bytearray()
    while value >= 128:
        result.append((value & 127) | 128)
        value >>= 7
    result.append(value)
    return bytes(result)


def integer(field, value):
    return varint(field << 3) + varint(value)


def data(field, value):
    return varint((field << 3) | 2) + varint(len(value)) + value


def dimension(value):
    return data(1, integer(1, value))


def value_info(name):
    shape = dimension(1) + dimension(4)
    tensor_type = integer(1, 1) + data(2, shape)
    return data(1, name.encode()) + data(2, data(1, tensor_type))


node = (
    data(1, b"input")
    + data(1, b"bias")
    + data(2, b"output")
    + data(3, b"synthetic_add")
    + data(4, b"Add")
)
bias = (
    integer(1, 4)
    + integer(2, 1)
    + data(4, pack("<4f", 1.0, 2.0, 3.0, 4.0))
    + data(8, b"bias")
)
graph = (
    data(1, node)
    + data(2, b"synthetic_add_graph")
    + data(5, bias)
    + data(11, value_info("input"))
    + data(12, value_info("output"))
)
model = integer(1, 9) + data(7, graph) + data(8, integer(2, 13))
destination = Path(__file__).with_name("synthetic-add-v1.onnx")
destination.write_bytes(model)
print(f"{destination.name}: {len(model)} bytes, SHA-256 {sha256(model).hexdigest()}")
