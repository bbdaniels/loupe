// The os_log calls Swift's os.Logger makes, for platform/logger.rs.
// A log handle is made once per subsystem and category and kept.
#include <os/log.h>
#include <stdint.h>

void *loupe_os_log_create(const char *subsystem, const char *category) {
    return (void *)os_log_create(subsystem, category);
}

// type is an os_log_type_t (0 default, 1 info, 2 debug, 16 error, 17 fault).
// The message is one string argument, public or private as Swift's
// `privacy:` would mark it.
void loupe_os_log_write(void *log, uint8_t type, int is_public, const char *message) {
    os_log_t l = (os_log_t)log;
    if (is_public) {
        os_log_with_type(l, (os_log_type_t)type, "%{public}s", message);
    } else {
        os_log_with_type(l, (os_log_type_t)type, "%{private}s", message);
    }
}
