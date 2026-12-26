"""Prints the inputs that the interpreter and the translation both run, each as a line of hexadecimal."""

import random

random.seed(1)

CODE = b"\0\0\1"

# A start code at each place of a buffer that ends right after it, or a little later, in bytes that almost make one.
for at in (*range(0, 40), 62, 63, 64, 65, 66, 95, 96, 97, 98):
    noise = bytes(random.choice([0, 0, 1, 2, 255]) for _ in range(at)).replace(CODE, b"\0\2\1")
    print((noise + CODE + bytes(random.choice([0, 1, 3]) for _ in range(random.choice([0, 1, 40])))).hex(), "keep")
# No start code, for the lengths around a block's end.
for length in (0, 1, 2, 3, 31, 32, 33, 34, 35, 65, 66, 67, 100):
    print((b"\0" * length).hex(), "keep")
    print((b"\1" * length).hex(), "keep")
    print((b"\0\1" * length)[:length].hex(), "keep")
