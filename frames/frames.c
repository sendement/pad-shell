/* A Vulkan layer that writes down when each frame was shown, for the shell's
 * HUD (src/hud.rs), and shows no more of them than the shell allows (0, as
 * it starts: any number). It draws nothing.
 *
 * The times go to /dev/shm/pad-shell-frames-<uid>/<pid>, a ring written by
 * the game and read by the shell; it gets its name when it is ready. The file is locked while the game lives:
 * one that can be locked is left over from a dead one. Whatever goes wrong
 * here, the game goes on without it.
 *
 * It is built twice. The one next to the game sees the frames the game
 * shows; the one next to the driver (OUT) those that come to the screen,
 * the made up ones of a frame generator between them too. A generator
 * inside the game (DLSS) is seen by the game's own marks for the driver:
 * one for each frame it really drew. */

#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
#include <vulkan/vk_layer.h>
#include <vulkan/vulkan.h>

#define EXPORT __attribute__((visibility("default")))
#define RING 1024
#define MAGIC 0x46485350u /* "PSHF" */

/* The same in src/hud.rs. */
struct shared {
	uint32_t magic, version, pid, width, height, mode, ring, api;
	_Atomic uint64_t count, marks;
	uint32_t vendor, gpu; /* PCI: the card the game draws on */
	uint32_t engine_version;
	_Atomic uint32_t limit; /* the shell's to write: frames in 1000 s */
	char name[64];  /* the program */
	char title[64]; /* the game, as its launcher calls it */
	char engine[32];
	uint8_t more[32];
	uint64_t at[RING];     /* a frame shown: CLOCK_MONOTONIC, ns */
	uint64_t marked[RING]; /* a frame drawn, by the game's marks */
};
/* The same in a 32-bit game's. */
_Static_assert(sizeof(struct shared) == 256 + 16 * RING && offsetof(struct shared, count) == 32 && offsetof(struct shared, limit) == 60 && offsetof(struct shared, at) == 256, "layout");

#ifdef OUT
#define SUFFIX ".out"
#else
#define SUFFIX ""
#endif

/* What the loader gives handles of one instance or device in common. */
#define KEY(h) (*(void **)(h))
#define MOST 64

struct instance {
	void *key;
	VkInstance handle;
	PFN_vkGetInstanceProcAddr gipa;
	PFN_vkDestroyInstance destroy;
	uint32_t api, engine_version;
	char engine[32];
};

struct device {
	void *key;
	PFN_vkGetDeviceProcAddr gdpa;
	PFN_vkDestroyDevice destroy;
	PFN_vkCreateSwapchainKHR create_swapchain;
	PFN_vkDestroySwapchainKHR destroy_swapchain;
	PFN_vkQueuePresentKHR present;
	PFN_vkSetLatencyMarkerNV mark;
	uint32_t api, vendor, gpu, engine_version;
	char engine[32];
	/* The biggest one: a launcher's or a video's small window isn't the game. */
	VkSwapchainKHR main;
	uint64_t area;
};

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static struct instance instances[MOST];
static struct device devices[MOST];
static struct shared *out;
static int out_fd = -1;
static char out_path[96];
/* The mark that is counted: the first of its kind the game made. */
static int marker = -1;
static uint64_t marked_id;

static struct instance *instance_of(void *key) {
	for (int i = 0; i < MOST; i++)
		if (instances[i].key == key) return &instances[i];
	return NULL;
}

static struct device *device_of(void *key) {
	for (int i = 0; i < MOST; i++)
		if (devices[i].key == key) return &devices[i];
	return NULL;
}

static void copy(char *to, size_t n, const char *from) {
	size_t i = 0;
	for (; from && from[i] && i < n - 1; i++) to[i] = from[i];
	to[i] = 0;
}

static uint64_t now(void) {
	struct timespec t;
	clock_gettime(CLOCK_MONOTONIC, &t);
	return (uint64_t)t.tv_sec * 1000000000u + (uint64_t)t.tv_nsec;
}

/* The program's name: a Windows one's from the command line Wine keeps. */
static void name_of(char *to, size_t n) {
	char buf[1024];
	int fd = open("/proc/self/cmdline", O_RDONLY | O_CLOEXEC);
	ssize_t got = fd < 0 ? 0 : read(fd, buf, sizeof buf - 1);
	if (fd >= 0) close(fd);
	if (got < 0) got = 0;
	buf[got] = 0;
	const char *base = buf;
	for (const char *p = buf; *p; p++)
		if (*p == '/' || *p == '\\') base = p + 1;
	copy(to, n, base);
}

/* With the lock held. */
static void open_out(void) {
	if (out) return;
	char dir[64], begun[104];
	snprintf(dir, sizeof dir, "/dev/shm/pad-shell-frames-%u", getuid());
	snprintf(out_path, sizeof out_path, "%s/%d" SUFFIX, dir, (int)getpid());
	snprintf(begun, sizeof begun, "%s.new", out_path);
	struct stat st;
	mkdir(dir, 0700);
	/* Another user's made in our name: nothing goes there. */
	if (lstat(dir, &st) || !S_ISDIR(st.st_mode) || st.st_uid != getuid()) return;
	unlink(begun);
	int fd = open(begun, O_RDWR | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600);
	if (fd < 0) return;
	void *m = MAP_FAILED;
	if (!flock(fd, LOCK_EX | LOCK_NB) && !ftruncate(fd, sizeof(struct shared)))
		m = mmap(NULL, sizeof(struct shared), PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
	if (m == MAP_FAILED) {
		unlink(begun);
		close(fd);
		return;
	}
	struct shared *s = m;
	s->version = 3;
	s->pid = (uint32_t)getpid();
	s->ring = RING;
	name_of(s->name, sizeof s->name);
	copy(s->title, sizeof s->title, getenv("PAD_SHELL_GAME"));
	atomic_thread_fence(memory_order_release);
	s->magic = MAGIC;
	if (rename(begun, out_path)) {
		unlink(begun);
		munmap(m, sizeof(struct shared));
		close(fd);
		return;
	}
	out = s;
	out_fd = fd;
}

static void close_out(void) {
	if (!out) return;
	unlink(out_path);
	/* The mapping stays: another thread may be writing its last frame. */
	close(out_fd);
	out_fd = -1;
	out = NULL;
}

__attribute__((destructor)) static void leave(void) {
	if (out && out->pid == (uint32_t)getpid()) unlink(out_path);
}

/* ------------------------------------------------------------ what is hooked */

static VKAPI_ATTR VkResult VKAPI_CALL CreateInstance(const VkInstanceCreateInfo *info, const VkAllocationCallbacks *a, VkInstance *to) {
	VkLayerInstanceCreateInfo *l = (VkLayerInstanceCreateInfo *)info->pNext;
	while (l && !(l->sType == VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO && l->function == VK_LAYER_LINK_INFO))
		l = (VkLayerInstanceCreateInfo *)l->pNext;
	if (!l) return VK_ERROR_INITIALIZATION_FAILED;
	PFN_vkGetInstanceProcAddr gipa = l->u.pLayerInfo->pfnNextGetInstanceProcAddr;
	PFN_vkCreateInstance next = (PFN_vkCreateInstance)gipa(NULL, "vkCreateInstance");
	if (!next) return VK_ERROR_INITIALIZATION_FAILED;
	l->u.pLayerInfo = l->u.pLayerInfo->pNext;
	VkResult r = next(info, a, to);
	if (r != VK_SUCCESS) return r;
	pthread_mutex_lock(&lock);
	struct instance *i = instance_of(NULL);
	if (i) {
		const VkApplicationInfo *app = info->pApplicationInfo;
		*i = (struct instance){.key = KEY(*to), .handle = *to, .gipa = gipa,
			.destroy = (PFN_vkDestroyInstance)gipa(*to, "vkDestroyInstance"),
			.api = app ? app->apiVersion : 0, .engine_version = app ? app->engineVersion : 0};
		copy(i->engine, sizeof i->engine, app ? app->pEngineName : NULL);
	}
	pthread_mutex_unlock(&lock);
	if (!i) {
		/* No room to pass its calls on by. */
		((PFN_vkDestroyInstance)gipa(*to, "vkDestroyInstance"))(*to, a);
		return VK_ERROR_INITIALIZATION_FAILED;
	}
	return r;
}

static VKAPI_ATTR void VKAPI_CALL DestroyInstance(VkInstance h, const VkAllocationCallbacks *a) {
	if (!h) return;
	pthread_mutex_lock(&lock);
	struct instance *i = instance_of(KEY(h));
	PFN_vkDestroyInstance next = i ? i->destroy : NULL;
	if (i) memset(i, 0, sizeof *i);
	pthread_mutex_unlock(&lock);
	if (next) next(h, a);
}

static VKAPI_ATTR VkResult VKAPI_CALL CreateDevice(VkPhysicalDevice p, const VkDeviceCreateInfo *info, const VkAllocationCallbacks *a, VkDevice *to) {
	VkLayerDeviceCreateInfo *l = (VkLayerDeviceCreateInfo *)info->pNext;
	while (l && !(l->sType == VK_STRUCTURE_TYPE_LOADER_DEVICE_CREATE_INFO && l->function == VK_LAYER_LINK_INFO))
		l = (VkLayerDeviceCreateInfo *)l->pNext;
	if (!l) return VK_ERROR_INITIALIZATION_FAILED;
	PFN_vkGetInstanceProcAddr gipa = l->u.pLayerInfo->pfnNextGetInstanceProcAddr;
	PFN_vkGetDeviceProcAddr gdpa = l->u.pLayerInfo->pfnNextGetDeviceProcAddr;
	pthread_mutex_lock(&lock);
	struct instance *i = instance_of(KEY(p));
	VkInstance inst = i ? i->handle : VK_NULL_HANDLE;
	struct instance made = i ? *i : (struct instance){0};
	pthread_mutex_unlock(&lock);
	VkPhysicalDeviceProperties about = {0};
	PFN_vkGetPhysicalDeviceProperties ask = (PFN_vkGetPhysicalDeviceProperties)gipa(inst, "vkGetPhysicalDeviceProperties");
	if (ask) ask(p, &about);
	PFN_vkCreateDevice next = (PFN_vkCreateDevice)gipa(inst, "vkCreateDevice");
	if (!next) return VK_ERROR_INITIALIZATION_FAILED;
	l->u.pLayerInfo = l->u.pLayerInfo->pNext;
	VkResult r = next(p, info, a, to);
	if (r != VK_SUCCESS) return r;
#define GET(n) (PFN_vk##n) gdpa(*to, "vk" #n)
	pthread_mutex_lock(&lock);
	struct device *d = device_of(NULL);
	if (d) {
		*d = (struct device){.key = KEY(*to), .gdpa = gdpa, .destroy = GET(DestroyDevice),
			.create_swapchain = GET(CreateSwapchainKHR), .destroy_swapchain = GET(DestroySwapchainKHR),
			.present = GET(QueuePresentKHR), .mark = GET(SetLatencyMarkerNV), .api = made.api,
			.vendor = about.vendorID, .gpu = about.deviceID, .engine_version = made.engine_version};
		memcpy(d->engine, made.engine, sizeof d->engine);
	}
	pthread_mutex_unlock(&lock);
	if (!d) {
		(GET(DestroyDevice))(*to, a);
		return VK_ERROR_INITIALIZATION_FAILED;
	}
	return r;
}

static VKAPI_ATTR void VKAPI_CALL DestroyDevice(VkDevice h, const VkAllocationCallbacks *a) {
	if (!h) return;
	pthread_mutex_lock(&lock);
	struct device *d = device_of(KEY(h));
	PFN_vkDestroyDevice next = d ? d->destroy : NULL;
	if (d) memset(d, 0, sizeof *d);
	int left = 0;
	for (int i = 0; i < MOST; i++) left += devices[i].key != NULL;
	if (!left) close_out();
	pthread_mutex_unlock(&lock);
	if (next) next(h, a);
}

static VKAPI_ATTR VkResult VKAPI_CALL CreateSwapchainKHR(VkDevice h, const VkSwapchainCreateInfoKHR *info, const VkAllocationCallbacks *a, VkSwapchainKHR *to) {
	pthread_mutex_lock(&lock);
	struct device *d = device_of(KEY(h));
	PFN_vkCreateSwapchainKHR next = d ? d->create_swapchain : NULL;
	pthread_mutex_unlock(&lock);
	if (!next) return VK_ERROR_INITIALIZATION_FAILED;
	VkSwapchainKHR old = info->oldSwapchain;
	VkResult r = next(h, info, a, to);
	if (r != VK_SUCCESS) return r;
	uint64_t area = (uint64_t)info->imageExtent.width * info->imageExtent.height;
	pthread_mutex_lock(&lock);
	d = device_of(KEY(h));
	/* In the place of the main one, or bigger. */
	if (d && (!d->main || d->main == old || area >= d->area)) {
		d->main = *to;
		d->area = area;
		open_out();
		if (out) {
			out->width = info->imageExtent.width;
			out->height = info->imageExtent.height;
			out->mode = info->presentMode;
			out->api = d->api;
			out->vendor = d->vendor;
			out->gpu = d->gpu;
			out->engine_version = d->engine_version;
			memcpy(out->engine, d->engine, sizeof out->engine);
		}
	}
	pthread_mutex_unlock(&lock);
	return r;
}

static VKAPI_ATTR void VKAPI_CALL DestroySwapchainKHR(VkDevice h, VkSwapchainKHR s, const VkAllocationCallbacks *a) {
	pthread_mutex_lock(&lock);
	struct device *d = device_of(KEY(h));
	PFN_vkDestroySwapchainKHR next = d ? d->destroy_swapchain : NULL;
	if (d && s && d->main == s) {
		d->main = VK_NULL_HANDLE;
		d->area = 0;
	}
	pthread_mutex_unlock(&lock);
	if (next) next(h, s, a);
}

#ifndef OUT
/* The game's next frame begins no sooner than this. */
static uint64_t due;

/* How long this one waits after it was shown: with the lock held. Waiting
 * then, not before, the game takes the buttons as they are when it goes on. */
static uint64_t wait_till(uint32_t limit) {
	/* Nothing below one frame a second: the shell's mistake would look like
	 * a game that hangs. */
	if (limit < 1000) {
		due = 0;
		return 0;
	}
	uint64_t span = 1000000000000u / limit, t = now();
	due += span;
	/* A slow frame is not made up for by fast ones; nor is a longer wait
	 * left from a lower limit. */
	if (due < t || due > t + span) due = due < t ? t : t + span;
	return due;
}
#endif

static VKAPI_ATTR VkResult VKAPI_CALL QueuePresentKHR(VkQueue q, const VkPresentInfoKHR *info) {
	uint64_t t = now();
	pthread_mutex_lock(&lock);
	struct device *d = device_of(KEY(q));
	PFN_vkQueuePresentKHR next = d ? d->present : NULL;
	int ours = 0;
	if (d && out)
		for (uint32_t i = 0; i < info->swapchainCount; i++) {
			/* The main one gone: whichever is shown now. */
			if (!d->main) d->main = info->pSwapchains[i];
			if (info->pSwapchains[i] != d->main) continue;
			uint64_t n = atomic_load_explicit(&out->count, memory_order_relaxed);
			out->at[n % RING] = t;
			atomic_store_explicit(&out->count, n + 1, memory_order_release);
			ours = 1;
			break;
		}
	pthread_mutex_unlock(&lock);
	if (!next) return VK_ERROR_DEVICE_LOST;
	VkResult r = next(q, info);
#ifndef OUT
	if (ours) {
		pthread_mutex_lock(&lock);
		uint64_t till = out ? wait_till(atomic_load_explicit(&out->limit, memory_order_relaxed)) : 0;
		pthread_mutex_unlock(&lock);
		if (till) {
			struct timespec at = {.tv_sec = (time_t)(till / 1000000000u), .tv_nsec = (long)(till % 1000000000u)};
			while (clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &at, NULL) == EINTR) {}
		}
	}
#else
	(void)ours;
#endif
	return r;
}

static VKAPI_ATTR void VKAPI_CALL SetLatencyMarkerNV(VkDevice h, VkSwapchainKHR s, const VkSetLatencyMarkerInfoNV *info) {
	uint64_t t = now();
	pthread_mutex_lock(&lock);
	struct device *d = device_of(KEY(h));
	PFN_vkSetLatencyMarkerNV next = d ? d->mark : NULL;
	/* Of what a frame is made of one thing is enough: not every game marks
	 * them all. Those "out of band" are the generator's. */
	int m = (int)info->marker;
	if (m == VK_LATENCY_MARKER_SIMULATION_START_NV || m == VK_LATENCY_MARKER_RENDERSUBMIT_START_NV || m == VK_LATENCY_MARKER_PRESENT_START_NV) {
		if (marker < 0) marker = m;
		/* One frame may be marked twice. */
		if (out && m == marker && (!info->presentID || info->presentID != marked_id)) {
			marked_id = info->presentID;
			uint64_t n = atomic_load_explicit(&out->marks, memory_order_relaxed);
			out->marked[n % RING] = t;
			atomic_store_explicit(&out->marks, n + 1, memory_order_release);
		}
	}
	pthread_mutex_unlock(&lock);
	if (next) next(h, s, info);
}

/* ----------------------------------------------------------- the loader's way in */

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL GetDeviceProcAddr(VkDevice h, const char *name);
static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL GetInstanceProcAddr(VkInstance h, const char *name);

#define HOOK(n) \
	if (!strcmp(name, "vk" #n)) return (PFN_vkVoidFunction)n

static PFN_vkVoidFunction device_hook(const char *name) {
	HOOK(GetDeviceProcAddr);
	HOOK(DestroyDevice);
	HOOK(CreateSwapchainKHR);
	HOOK(DestroySwapchainKHR);
	HOOK(QueuePresentKHR);
	HOOK(SetLatencyMarkerNV);
	return NULL;
}

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL GetDeviceProcAddr(VkDevice h, const char *name) {
	pthread_mutex_lock(&lock);
	struct device *d = h ? device_of(KEY(h)) : NULL;
	PFN_vkGetDeviceProcAddr next = d ? d->gdpa : NULL;
	pthread_mutex_unlock(&lock);
	if (!next) return NULL;
	PFN_vkVoidFunction theirs = next(h, name);
	PFN_vkVoidFunction ours = device_hook(name);
	/* Swapchains not turned on: none here either. */
	return ours && theirs ? ours : theirs;
}

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL GetInstanceProcAddr(VkInstance h, const char *name) {
	HOOK(GetInstanceProcAddr);
	HOOK(CreateInstance);
	HOOK(DestroyInstance);
	HOOK(CreateDevice);
	if (!h) return NULL;
	pthread_mutex_lock(&lock);
	struct instance *i = instance_of(KEY(h));
	PFN_vkGetInstanceProcAddr next = i ? i->gipa : NULL;
	pthread_mutex_unlock(&lock);
	if (!next) return NULL;
	PFN_vkVoidFunction theirs = next(h, name);
	PFN_vkVoidFunction ours = device_hook(name);
	return ours && theirs ? ours : theirs;
}

EXPORT VKAPI_ATTR VkResult VKAPI_CALL vkNegotiateLoaderLayerInterfaceVersion(VkNegotiateLayerInterface *v) {
	if (!v || v->sType != LAYER_NEGOTIATE_INTERFACE_STRUCT) return VK_ERROR_INITIALIZATION_FAILED;
	if (v->loaderLayerInterfaceVersion > 2) v->loaderLayerInterfaceVersion = 2;
	v->pfnGetInstanceProcAddr = GetInstanceProcAddr;
	v->pfnGetDeviceProcAddr = GetDeviceProcAddr;
	v->pfnGetPhysicalDeviceProcAddr = NULL;
	return VK_SUCCESS;
}
