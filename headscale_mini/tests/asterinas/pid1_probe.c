#define _GNU_SOURCE

#include <errno.h>
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <netinet/in.h>
#include <stddef.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/prctl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

static void report(const char *name, long rc)
{
    int saved_errno = errno;
    printf("ASTERINAS_PROBE %s rc=%ld errno=%d (%s)\n", name, rc,
           saved_errno, saved_errno ? strerror(saved_errno) : "ok");
}

static void probe_socket(const char *name, int domain, int type, int protocol)
{
    errno = 0;
    int fd = socket(domain, type, protocol);
    report(name, fd);
    if (fd >= 0)
        close(fd);
}

static void probe_socketpair(void)
{
    int pair[2] = {-1, -1};
    errno = 0;
    int rc = socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, pair);
    report("socketpair_unix_stream", rc);
    if (rc == 0) {
        close(pair[0]);
        close(pair[1]);
    }
}

static void probe_seccomp_filter(const char *name, int use_seccomp_syscall)
{
    static const struct sock_filter instructions[] = {
        BPF_STMT(BPF_LD | BPF_W | BPF_ABS,
                 (unsigned int)offsetof(struct seccomp_data, nr)),
        BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, SYS_getuid, 0, 1),
        BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_TRAP),
        BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ALLOW),
    };
    static const struct sock_fprog program = {
        .len = sizeof(instructions) / sizeof(instructions[0]),
        .filter = (struct sock_filter *)instructions,
    };

    errno = 0;
    pid_t child = fork();
    if (child < 0) {
        report("seccomp_fork", -1);
        return;
    }
    if (child == 0) {
        if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0)
            _exit(70);
        if (use_seccomp_syscall) {
#ifdef SYS_seccomp
            if (syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER, 0, &program) != 0)
                _exit(71);
#else
            _exit(72);
#endif
        } else if (prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, &program, 0, 0) != 0) {
            _exit(73);
        }
        (void)syscall(SYS_getuid);
        _exit(0);
    }

    int status = 0;
    pid_t waited;
    do {
        waited = waitpid(child, &status, 0);
    } while (waited < 0 && errno == EINTR);

    if (waited < 0) {
        report(name, -1);
    } else if (WIFSIGNALED(status)) {
        printf("ASTERINAS_PROBE %s signal=%d expected_sigsys=%d %s\n",
               name, WTERMSIG(status), SIGSYS,
               WTERMSIG(status) == SIGSYS ? "PASS" : "FAIL");
    } else if (WIFEXITED(status)) {
        printf("ASTERINAS_PROBE %s exit=%d expected_sigsys=1 FAIL\n",
               name, WEXITSTATUS(status));
    } else {
        printf("ASTERINAS_PROBE %s status=unknown FAIL\n", name);
    }
}

static void probe_seccomp(void)
{
    errno = 0;
    int mode = prctl(PR_GET_SECCOMP, 0, 0, 0, 0);
    report("prctl_get_seccomp", mode);

#ifdef SYS_seccomp
    unsigned int action = SECCOMP_RET_TRAP;
    errno = 0;
    long available = syscall(SYS_seccomp, SECCOMP_GET_ACTION_AVAIL, 0, &action);
    report("seccomp_317_get_action_avail", available);
#else
    printf("ASTERINAS_PROBE seccomp_317_get_action_avail unavailable_at_compile_time\n");
#endif

    errno = 0;
    int nnp_rc = prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
    report("prctl_no_new_privs", nnp_rc);

    probe_seccomp_filter("prctl_set_seccomp_filter", 0);
    probe_seccomp_filter("seccomp_317_set_filter", 1);
}

int main(void)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    printf("ASTERINAS_PROBE start pid=%ld uid=%ld euid=%ld\n",
           (long)getpid(), (long)getuid(), (long)geteuid());

    errno = 0;
    int mkdir_rc = mkdir("/mnt", 0755);
    report("mkdir_mnt", mkdir_rc);

    // The Firecracker test drive is an actual ext4 image. This checks the
    // guest's filesystem support before dropping the probe to an unprivileged
    // UID. A failure is recorded as evidence; it does not stop later probes.
    errno = 0;
    int mount_rc = mount("/dev/vda", "/mnt", "ext4", MS_NODEV | MS_NOSUID, NULL);
    report("mount_ext4_vda", mount_rc);

    if (geteuid() == 0) {
        errno = 0;
        int gid_rc = setgid(65534);
        report("drop_gid_65534", gid_rc);
        errno = 0;
        int uid_rc = setuid(65534);
        report("drop_uid_65534", uid_rc);
    }

    printf("ASTERINAS_PROBE unprivileged uid=%ld euid=%ld\n",
           (long)getuid(), (long)geteuid());

    probe_socket("socket_ipv4_udp", AF_INET, SOCK_DGRAM | SOCK_CLOEXEC,
                 IPPROTO_UDP);
    probe_socketpair();
    probe_socket("socket_packet_raw", AF_PACKET, SOCK_RAW, 0);

    probe_seccomp();

    for (;;) {
        sleep(1);
    }
}
