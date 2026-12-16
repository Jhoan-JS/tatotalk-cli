# 07 · Media download and upload protocol

> **Status: working end to end.** Chunked upload of photos and arbitrary large files, streaming download, and resume are all supported.

---

## 1. The location argument

The `location` of `upload.getFile#E3A6CFB5 { location, offset:int, limit:int }` must be one of these two **legacy TL** structs:

```
photo    →  inputFileLocation#14637196 { volume_id:long, local_id:int, secret:long }
              volume_id = photo.id            ← id field of the photo object (64-bit)
              local_id  = v1 >> 32            ← high 32 bits of photoSize.location.v1 (different for each size)
              secret    = v2                  ← photoSize.location.v2 (equals access_hash on the large y/z sizes)

document →  inputDocumentFileLocation#430F0724 { id:long, access_hash:long, version:int }
              id and access_hash come from the document object itself; version is always 0
```

`photoSize.location#44071204` (a 28-byte payload `f1,f2,date,v1,v2`) is only location metadata inside a size descriptor. It **cannot** be sent as the `location` of `upload.getFile`. Doing so makes the server hang silently for 25 seconds instead of returning an error. The right struct with the wrong field values returns `RPC 404: NOT_FOUND`.

---

## 2. How the field mapping was found (dynamic hook)

Static disassembly shows the struct shape. Where each field's value comes from was confirmed with a dynamic hook:

1. Locate the client's `InputFileLocation::write` (32-bit Windows build, `imagebase = 0x100000`, RVA `0x102910`, prologue bytes `51 53 8b d9`).
2. With Frida `Interceptor.attach`, read `this.context.ecx` and take 24 bytes starting at `[[ecx]+8]`. That is the real `volume_id / local_id / secret`.
3. Trigger a photo download and a file download in the client, then match those values against the `photoSize` fields in the raw message TL. That locks the mapping above.

---

## 3. Why every `document` returned 404 (inner ctor `0x87232BC7`)

Early on, every photo downloaded and every document returned 404. A byte-level compare showed a parse shift, not a server that never stored the file:

```
messageMediaDocument#7C4414D3:
  ctor | flags:int | 87232BC7 (inner ctor) | id:long | access_hash:long | date:int | mime:string | size:int | thumbs...
```

A `photo` has no inner constructor. A `document` adds a 4-byte inner ctor, `0x87232BC7`. Skipping those 4 bytes lines `id` and `access_hash` up, and document and archive downloads then succeed. A measured 219.4 MB ZIP downloaded in full, and the CRC matched.

---

## 4. Resume and large files

1. **4-byte offset limit.** The `offset` field of `upload.getFile` is an `int32`. The unsigned ceiling is about 4091 MB (2 GB if the server reads it as signed). Past the file length, the server returns `404 NOT_FOUND`.
2. **Streaming `.part` files and resume.** `download` streams into `<target>.part`, prints progress to `stderr` every 8 MB, checks `document.size`, then renames the file atomically. Re-running the same command after an interrupt resumes.
3. **Default directory and extension.** If `--out` is omitted or is a directory, files go to `<default_download_dir>/<MMDD>/`. Documents prefer `documentAttributeFilename`. Photos are corrected to `.jpg`, `.png`, `.webp`, or `.gif` by `ext_from_magic` on the file header.

---

## 5. Upload-side rules

- `upload.saveFilePart#B304A621` has exactly 3 fields: `file_id:long | file_part:int | bytes:bytes` (do not add `file_total_parts`).
- The client uses **32 KB** parts (a photo of about 256 KB is 8 parts). The CLI matches that.
- Sending a document requires `documentAttributeFilename#15590068 { file_name:string }` inside `attributes`. Otherwise the server object has no filename.

---

## 6. Verified structs and common mistakes

```
photo#9288DD29        ctor(4) | flags(4) | id:long(8) | access_hash:long(8) | date:int(4) | sizes:Vector<PhotoSize>
photoSize#77BFB61B    ctor(4) | type:string | location(32) | h:int(4) | w:int(4) | size:int(4)
photoSize.location#44071204
                      ctor(4) | f1:int(4) | f2:int(4) | date:int(4) | v1:long(8) | v2:long(8)
document#7C4414D3     ctor(4) | flags(4) | 87232BC7(4) | id:long(8) | access_hash:long(8) | date:int(4) | mime:string | size:int(4) | ...
upload.getFile#E3A6CFB5   location | offset:int | limit:int
upload.file#096A18D5      type:Storage.FileType | mtime:int | bytes
```

### Notes

- The two `photoSize.location#44071204` values carried inside `messageMediaDocument` are thumbnail previews only. Download the file body with `inputDocumentFileLocation#430F0724`.
- `flags.1` alone does not mean the message has media. A `message` ends with the fixed placeholder `0x4F2B9479`. Detect a real media constructor as well.
- For tests against the live service, use a group created for that purpose so everyday work chats stay untouched.
