# Limine protocol header, as the record

`include/limine.h` is copied verbatim from
https://github.com/Limine-Bootloader/limine-protocol, branch `trunk`, commit
`509d88368e72cd76b6e334a293640d51dc34e253` (2026-12-31). SPDX 0BSD, notice in
the file itself.

It is here because `kernel/src/boot/mod.rs` hard-codes the request IDs and the
struct layouts, and those numbers are a contract that fails silently when it is
wrong: a wrong ID gets no response and the kernel simply never learns the
answer. Guessing one costs a day. This file is what they are checked against.

Checked against it on 2027-01-02, all five that the kernel already used:

    BASE_REVISION           0xf9562b2d5c95a6c8 0x6a7b384944536bdc
    FRAMEBUFFER_REQUEST     0x9d5827dcd881dd75 0xa3148604f6fab11b
    MEMMAP_REQUEST          0x67cf3d9d378a806f 0xe304acdfc50c3c62
    HHDM_REQUEST            0x48dcf1cb8ad2b852 0x63984e959a98244b
    FIRMWARE_TYPE_REQUEST   0x8c2f75d90bef28a8 0x7045a4688eac00c3
    STACK_SIZE_REQUEST      0x224ef0460a8e8926 0xe1cb0fc25f46ea3d

and the one the boot flag needs, not yet wired in:

    EXECUTABLE_CMDLINE_REQUEST  0x4b161536e598651e 0xb390ad4a2f1f303a
    struct limine_executable_cmdline_response { uint64_t revision; char *cmdline; }
