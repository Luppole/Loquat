#include <stdint.h>
#include <stdio.h>

static int64_t steps(double cx, double cy, int64_t limit) {
    double x = 0.0, y = 0.0;
    for (int64_t i = 0; i < limit; i++) {
        double x2 = x * x, y2 = y * y;
        if (x2 + y2 > 4.0) return i;
        y = 2.0 * x * y + cy;
        x = x2 - y2 + cx;
    }
    return limit;
}

int main(void) {
    int64_t size = 500, limit = 1000, count = 0;
    for (int64_t row = 0; row < size; row++)
        for (int64_t column = 0; column < size; column++)
            if (steps(3.0 * column / size - 2.25, 3.0 * row / size - 1.5, limit) == limit) count++;
    printf("%lld\n", (long long)count);
}
