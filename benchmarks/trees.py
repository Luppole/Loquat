class Leaf:
    pass

class Node:
    __match_args__ = ("left", "right")
    def __init__(self, left, right):
        self.left = left
        self.right = right

LEAF = Leaf()

def build(depth):
    return LEAF if depth == 0 else Node(build(depth - 1), build(depth - 1))

def size(tree):
    match tree:
        case Leaf():
            return 1
        case Node(left, right):
            return 1 + size(left) + size(right)

total = 0
for _ in range(40):
    total += size(build(15))
print(total)
