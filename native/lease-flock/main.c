#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#elif defined(__linux__)
#define _GNU_SOURCE
#endif

#include <errno.h>
#include <fcntl.h>
#include <string.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <unistd.h>
#ifdef __APPLE__
#include <libproc.h>
#include <stdint.h>
#include <stdlib.h>
#endif

static int open_regular_nofollow(const char *path, struct stat *st) {
  int fd;
  do {
    fd = open(path, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC);
  } while (fd < 0 && errno == EINTR);
  if (fd < 0) return -1;
  if (fstat(fd, st) != 0 || !S_ISREG(st->st_mode)) {
    close(fd);
    return -1;
  }
  return fd;
}

#if defined(__linux__)
static int check_open(const char *path) {
  struct stat st;
  int fd = open_regular_nofollow(path, &st);
  if (fd < 0) return 11;
  if (fcntl(fd, F_SETLEASE, F_WRLCK) == 0) {
    (void)fcntl(fd, F_SETLEASE, F_UNLCK);
    close(fd);
    return 0;
  }
  int err = errno;
  close(fd);
  if (err == EAGAIN || err == EWOULDBLOCK) return 10;
  if (err == EACCES || err == EPERM || err == EINVAL || err == ENOSYS ||
      err == EOPNOTSUPP || err == ENOTSUP) {
    return 12;
  }
  return 11;
}
#elif defined(__APPLE__)
#define MAX_PROCESS_PIDS 262144U
#define MAX_PID_FDS 262144U

static int list_same_uid_pids(uid_t uid, pid_t **out_pids, int *out_count) {
  size_t capacity = 0;
  pid_t *pids = NULL;
  for (int attempt = 0; attempt < 4; attempt++) {
    int needed = proc_listpids(PROC_UID_ONLY, (uint32_t)uid, NULL, 0);
    if (needed < 0) {
      free(pids);
      return -1;
    }
    if (needed == 0) {
      free(pids);
      *out_pids = NULL;
      *out_count = 0;
      return 0;
    }
    size_t target = (size_t)needed + 1024U * sizeof(pid_t);
    if (target > MAX_PROCESS_PIDS * sizeof(pid_t)) {
      target = MAX_PROCESS_PIDS * sizeof(pid_t);
    }
    if (target > capacity) {
      pid_t *next = realloc(pids, target);
      if (!next) {
        free(pids);
        return -1;
      }
      pids = next;
      capacity = target;
    }
    int bytes = proc_listpids(PROC_UID_ONLY, (uint32_t)uid, pids, (int)capacity);
    if (bytes < 0) {
      free(pids);
      return -1;
    }
    if ((size_t)bytes < capacity) {
      *out_pids = pids;
      *out_count = bytes / (int)sizeof(pid_t);
      return 0;
    }
  }
  free(pids);
  return -1;
}

static int check_open(const char *path) {
  struct stat st;
  int fd = open_regular_nofollow(path, &st);
  if (fd < 0) return 11;
  dev_t target_dev = st.st_dev;
  ino_t target_ino = st.st_ino;
  close(fd);

  pid_t *pids = NULL;
  int pid_count = 0;
  if (list_same_uid_pids(getuid(), &pids, &pid_count) != 0) return 11;

  pid_t self_pid = getpid();
  struct proc_fdinfo *fds = NULL;
  size_t fd_capacity = 0;
  int result = 0;

  for (int p = 0; p < pid_count; p++) {
    pid_t pid = pids[p];
    if (pid <= 0 || pid == self_pid) continue;

    int fd_bytes = 0;
    int fetched = 0;
    for (int attempt = 0; attempt < 4; attempt++) {
      errno = 0;
      int needed = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, NULL, 0);
      if (needed < 0 || (needed == 0 && errno != 0)) {
        if (errno == ESRCH || errno == ENOENT || errno == EPERM || errno == EACCES) {
          fetched = 1;
          fd_bytes = 0;
          break;
        }
        result = 11;
        goto cleanup;
      }
      if (needed == 0) {
        fetched = 1;
        fd_bytes = 0;
        break;
      }
      size_t target = (size_t)needed + 64U * sizeof(struct proc_fdinfo);
      if (target > MAX_PID_FDS * sizeof(struct proc_fdinfo)) {
        target = MAX_PID_FDS * sizeof(struct proc_fdinfo);
      }
      if (target > fd_capacity) {
        struct proc_fdinfo *next = realloc(fds, target);
        if (!next) {
          result = 11;
          goto cleanup;
        }
        fds = next;
        fd_capacity = target;
      }
      errno = 0;
      int bytes = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, fds, (int)fd_capacity);
      if (bytes < 0 || (bytes == 0 && errno != 0)) {
        if (errno == ESRCH || errno == ENOENT || errno == EPERM || errno == EACCES) {
          fetched = 1;
          fd_bytes = 0;
          break;
        }
        result = 11;
        goto cleanup;
      }
      if ((size_t)bytes < fd_capacity) {
        fetched = 1;
        fd_bytes = bytes;
        break;
      }
    }
    if (!fetched) {
      result = 11;
      goto cleanup;
    }

    int fd_count = fd_bytes / (int)sizeof(struct proc_fdinfo);
    for (int i = 0; i < fd_count; i++) {
      if (fds[i].proc_fdtype != PROX_FDTYPE_VNODE) continue;
      struct vnode_fdinfo vinfo;
      errno = 0;
      int info_bytes = proc_pidfdinfo(
          pid, fds[i].proc_fd, PROC_PIDFDVNODEINFO, &vinfo, (int)sizeof(vinfo));
      if (info_bytes <= 0) {
        if (errno == ESRCH || errno == ENOENT || errno == EBADF || errno == ENOTSUP ||
            errno == EPERM || errno == EACCES) {
          continue;
        }
        result = 11;
        goto cleanup;
      }
      if (info_bytes != (int)sizeof(vinfo)) {
        result = 11;
        goto cleanup;
      }
      if ((dev_t)vinfo.pvi.vi_stat.vst_dev == target_dev &&
          (ino_t)vinfo.pvi.vi_stat.vst_ino == target_ino) {
        result = 10;
        goto cleanup;
      }
    }
  }

cleanup:
  free(fds);
  free(pids);
  return result;
}
#else
static int check_open(const char *path) {
  (void)path;
  return 12;
}
#endif

/* Without arguments: fd 3 is a duplicate of the parent's open file description.
 * The flock stays with that description after this helper exits, until the
 * parent closes it.
 *
 * With `--check-open <path>`: checks whether any open descriptor references the
 * regular file at `<path>` (0 = clear, 10 = open, 11 = unknown/fail-closed,
 * 12 = unsupported/fallback). */
int main(int argc, char **argv) {
  if (argc == 1) {
    if (flock(3, LOCK_EX | LOCK_NB) == 0) return 0;
    return (errno == EWOULDBLOCK || errno == EAGAIN) ? 10 : 11;
  }
  if (argc == 3 && strcmp(argv[1], "--check-open") == 0 && argv[2][0] != '\0') {
    return check_open(argv[2]);
  }
  return 11;
}
