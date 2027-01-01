def make(n, scale):
    return [[scale * (i - j) * (i + j) for j in range(n)] for i in range(n)]


def multiply(a, b):
    n = len(a)
    out = []
    for i in range(n):
        row = [0.0] * n
        for j in range(n):
            total = 0.0
            for k in range(n):
                total += a[i][k] * b[k][j]
            row[j] = total
        out.append(row)
    return out


n = 300
c = multiply(make(n, 1.0 / n), make(n, 2.0 / n))
print(c[n // 2][n // 2])
