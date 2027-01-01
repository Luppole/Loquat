def steps(cx, cy, limit):
    x = y = 0.0
    for i in range(limit):
        x2 = x * x
        y2 = y * y
        if x2 + y2 > 4.0:
            return i
        y = 2.0 * x * y + cy
        x = x2 - y2 + cx
    return limit


def inside(size, limit):
    count = 0
    for row in range(size):
        for column in range(size):
            n = steps(3.0 * column / size - 2.25, 3.0 * row / size - 1.5, limit)
            if n == limit:
                count += 1
    return count


print(inside(500, 1000))
