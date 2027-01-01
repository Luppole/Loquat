#include <stdio.h>
#include <stdlib.h>

static double *make(int n, double scale) {
    double *m = malloc((size_t)n * n * sizeof(double));
    for (int i = 0; i < n; i++)
        for (int j = 0; j < n; j++) m[i * n + j] = scale * (i - j) * (i + j);
    return m;
}

static double *multiply(double *a, double *b, int n) {
    double *out = malloc((size_t)n * n * sizeof(double));
    for (int i = 0; i < n; i++) {
        for (int j = 0; j < n; j++) {
            double total = 0.0;
            for (int k = 0; k < n; k++) total += a[i * n + k] * b[k * n + j];
            out[i * n + j] = total;
        }
    }
    return out;
}

int main(void) {
    int n = 300;
    double *c = multiply(make(n, 1.0 / n), make(n, 2.0 / n), n);
    printf("%.17g\n", c[n / 2 * n + n / 2]);
}
