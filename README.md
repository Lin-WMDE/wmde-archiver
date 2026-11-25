# wmde-archiver

Archiver for WMDE: opens an archive as a list, unpacks it, creates new archives and adds to
or deletes from existing ones. The file manager hands every archive operation to it; it has
no archive code of its own.

Written here rather than forked, so it has no upstream and is never merged from anywhere.

A front end, not a compressor. Formats are served by what the system already has:

    libarchive   zip, tar and its compressed forms, iso, cab, cpio, deb, rpm and the rest
                 of what libarchive reads; writes zip (with AES-256) and tar.gz/xz/zst
    7z           the 7z format in full, and RAR for reading, passwords included
    rar          creating and changing RAR, only when the user has installed it

Unpacking goes through a hidden staging folder inside the destination: nothing lands in
place until the result has been checked for paths outside the destination, links pointing
out of it and setuid bits.

Command line, the contract with the file manager:

    wmde-archiver [FILE...]
    wmde-archiver --extract-here FILE...
    wmde-archiver --extract-to [--dest DIR] FILE...
    wmde-archiver --compress FILE...
