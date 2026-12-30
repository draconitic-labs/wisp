#!/bin/sh
# Builds a machine: a Linux kernel with one wisp program inside it, as a
# single file that UEFI firmware starts.
#
#   machine/build.sh LINUX_SOURCE PROGRAM FONT_FOLDER OUT.efi
#
# PROGRAM is a static binary:
#   cargo build --release --target x86_64-unknown-linux-musl --example gallery
#
# Try it:   qemu-system-x86_64 -enable-kvm -m 256 -vga virtio -kernel OUT.efi
# On a PC:  copy it to a FAT-formatted USB stick as EFI/BOOT/BOOTX64.EFI
set -eu
here=$(cd "$(dirname "$0")" && pwd)
linux=$(realpath "$1") program=$(realpath "$2") fonts=$(realpath "$3") out=$(realpath "$4")
build=${BUILD:-$linux/build-wisp}
mkdir -p "$build/fonts"

# The whole file system: the program, as the kernel's init, and its fonts.
# Copied first, since the kernel's list takes no spaces in a path.
cp "$program" "$build/program"
cp "$fonts"/* "$build/fonts/"
{
    echo "dir /dev 0755 0 0"
    echo "nod /dev/console 0600 0 0 c 5 1"
    echo "dir /usr 0755 0 0"
    echo "dir /usr/share 0755 0 0"
    echo "dir /usr/share/fonts 0755 0 0"
    echo "file /init $build/program 0755 0 0"
    for f in "$build/fonts"/*; do echo "file /usr/share/fonts/$(basename "$f") $f 0644 0 0"; done
} >"$build/files.txt"

if [ ! -e "$build/.config" ] || [ "$here/kernel.config" -nt "$build/.config" ]; then
    make -C "$linux" O="$build" tinyconfig >/dev/null
    { cat "$here/kernel.config"; echo "CONFIG_INITRAMFS_SOURCE=\"$build/files.txt\""; } >"$build/wanted"
    (cd "$linux" && scripts/kconfig/merge_config.sh -m -O "$build" "$build/.config" "$build/wanted" >/dev/null)
    make -C "$linux" O="$build" olddefconfig >/dev/null
fi
make -C "$linux" O="$build" -j"${JOBS:-$(nproc)}" bzImage
cp "$build/arch/x86/boot/bzImage" "$out"
ls -l "$out"
