/* The kinds of socket a program run as an agent may open, written as a seccomp filter at build time
 * (modules/agent.nix): loaded by bubblewrap under `torq agent run` (--seccomp, modules/agent-run.sh) and by
 * torq-agent-scope in the agent's service (--families, agent/src/scope/main.rs), so both ways allow the same. The
 * families are what the service's RestrictAddressFamilies allows: unix, IPv4, IPv6 and netlink. Every other family is
 * refused as systemd refuses it (EAFNOSUPPORT), and `socketpair` of any family but unix, which systemd does not
 * judge: the packet filter's fence covers IPv4 and IPv6 only, and a socket to the hypervisor (AF_VSOCK), Bluetooth,
 * TIPC or RDS would be a way out past it (the security reader, 2026-11-17). Only this machine's own system call
 * ABI: a program of another (32-bit x86, whose socketcall hides the family from a filter) is ended, as the
 * service's SystemCallArchitectures=native ends it.
 *
 * And it keeps a program run as an agent from making a btrfs subvolume of its own, or sharing a file's blocks
 * into another (below: the limit on its home).
 *
 * Writes the filter (BPF) to its standard output. */
#include <errno.h>
#include <linux/btrfs.h>
#include <linux/fs.h>
#include <seccomp.h>
#include <stdio.h>
#include <sys/socket.h>
#include <unistd.h>

static const int allowed[] = { AF_UNIX, AF_INET, AF_INET6, AF_NETLINK };

static int is_allowed(int family) {
    for (unsigned i = 0; i < sizeof allowed / sizeof allowed[0]; i++)
        if (allowed[i] == family)
            return 1;
    return 0;
}

int main(void) {
    scmp_filter_ctx ctx = seccomp_init(SCMP_ACT_ALLOW);
    if (ctx == NULL)
        return 1;
    int rc = 0;
    /* Each family below the last allowed one that is not allowed, and every family above it (the argument
     * compared as the whole register: anything with a bit set past the family's is above). */
    for (int family = 0; family < AF_NETLINK; family++)
        if (!is_allowed(family))
            rc |= seccomp_rule_add(ctx, SCMP_ACT_ERRNO(EAFNOSUPPORT), SCMP_SYS(socket), 1, SCMP_A0(SCMP_CMP_EQ, family));
    rc |= seccomp_rule_add(ctx, SCMP_ACT_ERRNO(EAFNOSUPPORT), SCMP_SYS(socket), 1, SCMP_A0(SCMP_CMP_GT, AF_NETLINK));
    /* A pair of sockets made at once (socketpair) of no family but unix: `socket` above is not the only call that
     * makes one, and systemd's RestrictAddressFamilies judges `socket` alone (src/shared/seccomp-util.c,
     * seccomp_restrict_address_families: its rules are of SCMP_SYS(socket) only). The kernel makes a pair for few
     * families (unix, TIPC); unix is the one a program needs (its children's pipes, Node's among them). */
    rc |= seccomp_rule_add(ctx, SCMP_ACT_ERRNO(EAFNOSUPPORT), SCMP_SYS(socketpair), 1, SCMP_A0(SCMP_CMP_NE, AF_UNIX));
    /* And no io_uring: it makes a socket of any family by an operation of its own, never through the `socket`
     * call above (the controller's review, 2026-11-17). Refused as the agent's service refuses it (EPERM); a
     * program then does what it does where the kernel has none. */
    rc |= seccomp_rule_add(ctx, SCMP_ACT_ERRNO(EPERM), SCMP_SYS(io_uring_setup), 0);
    rc |= seccomp_rule_add(ctx, SCMP_ACT_ERRNO(EPERM), SCMP_SYS(io_uring_enter), 0);
    rc |= seccomp_rule_add(ctx, SCMP_ACT_ERRNO(EPERM), SCMP_SYS(io_uring_register), 0);
    /* And no btrfs subvolume or snapshot of its own (ADR-060): the agent's home is a subvolume whose quota group
     * has the limit (`torq agent home limit`, modules/agent-home.sh), and a subvolume made inside it would have a
     * group of its own, with no limit: what is written there would not count. Linux lets any account make one where
     * it may write (BTRFS_IOC_SUBVOL_CREATE needs no privilege); refused here as a privilege is (EPERM). The request
     * compared in its low 32 bits, as the kernel takes it. Deleting one, and reading what one is, stay as they are. */
    static const unsigned long subvolume_requests[] = { BTRFS_IOC_SUBVOL_CREATE, BTRFS_IOC_SUBVOL_CREATE_V2, BTRFS_IOC_SNAP_CREATE, BTRFS_IOC_SNAP_CREATE_V2 };
    for (unsigned i = 0; i < sizeof subvolume_requests / sizeof subvolume_requests[0]; i++)
        rc |= seccomp_rule_add(ctx, SCMP_ACT_ERRNO(EPERM), SCMP_SYS(ioctl), 1, SCMP_A1(SCMP_CMP_MASKED_EQ, 0xffffffffUL, subvolume_requests[i] & 0xffffffffUL));
    /* And no file's blocks shared into another (ADR-060, the security reader, 2026-11-22). btrfs's simple quotas
     * charge a block to the subvolume that first wrote it, so a file cloned into the home from anywhere else on the
     * disk would cost the home nothing: FICLONE and FICLONERANGE (btrfs's own CLONE and CLONE_RANGE are the same
     * numbers) and FIDEDUPERANGE are refused (EOPNOTSUPP, as a file system without them answers: `cp` and the like
     * then copy), and copy_file_range is refused as across file systems (EXDEV), so a program reads and writes
     * instead: what it copies is written anew, and counted. */
    static const unsigned long clone_requests[] = { FICLONE, FICLONERANGE, FIDEDUPERANGE };
    for (unsigned i = 0; i < sizeof clone_requests / sizeof clone_requests[0]; i++)
        rc |= seccomp_rule_add(ctx, SCMP_ACT_ERRNO(EOPNOTSUPP), SCMP_SYS(ioctl), 1, SCMP_A1(SCMP_CMP_MASKED_EQ, 0xffffffffUL, clone_requests[i] & 0xffffffffUL));
    rc |= seccomp_rule_add(ctx, SCMP_ACT_ERRNO(EXDEV), SCMP_SYS(copy_file_range), 0);
    if (rc != 0 || seccomp_export_bpf(ctx, STDOUT_FILENO) != 0) {
        fprintf(stderr, "agent-socket-families: the filter could not be made\n");
        return 1;
    }
    seccomp_release(ctx);
    return 0;
}
