#include <stddef.h>
#include <stdlib.h>

struct Pair {
    int lo;
    int hi;
};

/* One heap object, written through the pointer and read back. */
int scaled(int n) {
    int *p = malloc(sizeof(int));
    *p = n * 2;
    int r = *p;
    free(p);
    return r;
}

/* A heap cell stepped in place. */
int bumped(int n) {
    int *p = malloc(sizeof(int));
    *p = n;
    (*p)++;
    (*p) += 2;
    int r = *p;
    free(p);
    return r;
}

/* A heap record, written and read field by field. */
int pair_span(int a, int b) {
    struct Pair *q = malloc(sizeof(struct Pair));
    q->lo = a;
    q->hi = b;
    int r = q->hi - q->lo;
    free(q);
    return r;
}

/* Two allocations, released in the order C releases them. */
int summed(int a, int b) {
    int *x = malloc(sizeof(int));
    int *y = malloc(sizeof(int));
    *x = a;
    *y = b;
    int r = *x * 10 + *y;
    free(x);
    free(y);
    return r;
}
