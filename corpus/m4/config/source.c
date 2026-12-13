/* Configuration atoms in one file: a build option that is defined, a toggle
 * that is not, and a platform fact. The build defines USE_FAST, so the export
 * reads that branch and the generated crate makes the feature its default.
 */
#ifndef CONFIG_H
#define CONFIG_H

#define LIMIT 1000

int clamp(int value) {
    if (value > LIMIT) {
        return LIMIT;
    }
    if (value < -LIMIT) {
        return -LIMIT;
    }
    return value;
}

#ifdef USE_FAST
int scale(int value) {
    return value * 2;
}
#else
int scale(int value) {
    return value * 3;
}
#endif

#ifdef TRACE
int traced(int value) {
    return value + 1;
}
#else
int traced(int value) {
    return value - 1;
}
#endif

#if defined(__linux__)
int platform_marker(void) {
    return 1;
}
#else
int platform_marker(void) {
    return 2;
}
#endif

#endif
