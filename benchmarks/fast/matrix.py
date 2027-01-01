def make(n, scale):
    return [scale * (i - j) * (i + j) for i in range(n) for j in range(n)]


def multiply(a, b, n):
    out = [0.0] * (n * n)
    for i in range(n):
        for j in range(n):
            total = 0.0
            for k in range(n):
                total += a[i * n + k] * b[k * n + j]
            out[i * n + j] = total
    return out


n = 300
c = multiply(make(n, 1.0 / n), make(n, 2.0 / n), n)
print(c[n // 2 * n + n // 2])
