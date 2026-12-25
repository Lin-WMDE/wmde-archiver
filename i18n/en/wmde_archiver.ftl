app-title = Archiver
window-title = { $archive } - Archiver
no-archive = No archive is open

## The menus

menu-file = File
menu-commands = Commands
menu-view = View
menu-help = Help
menu-open-archive = Open archive...
menu-info = Information
menu-add = Add files...
menu-extract = Unpack to...
add = Add
test = Test
delete = Delete
reload = Reload

## The address row and the status bar

go-up = Up
status-items =
    { $items } { $items ->
        [one] item
       *[other] items
    }
status-selected = { $selected } selected

## About the archive

info-title = Archive information
info-file = File
info-archive-size = Archive size
info-files = Files
info-folders = Folders
info-unpacked = Unpacked size
info-ratio = Compression
info-ratio-value = {$percent}% of the original size
info-encryption = Encryption
info-encryption-none = None
info-encryption-data = File contents
info-encryption-names = Contents and names
info-names = Name encoding

## The progress window

progress-title = Unpacking
progress-percent = {$percent}% complete
unpacking = Unpacking "{$archive}"
unpacking-of = {$what} ({$number} of {$count})
cancel = Cancel
close = Close
choose-folder = Unpack into
unpack-here = Unpack here
unpack = Unpack
password-title = Password required
password-body = "{$archive}" is protected with a password.
password-wrong = The password is wrong
password-skipped = not unpacked: no password
conflict-title = "{$name}" already exists
conflict-body = The folder "{$folder}" already has a file with this name.
conflict-for-all = Do this for all remaining files
replace = Replace
skip = Skip
keep-both = Keep both
finished-title = Unpacking finished with problems
skipped-unsafe = {$count ->
    [one] {$count} entry was left out: it would have landed outside the folder
   *[other] {$count} entries were left out: they would have landed outside the folder
}
error-unsupported = not an archive, or a format this program does not read
error-corrupt = the archive is damaged ({$details})
error-no-space = not enough space on the disk

## Creating an archive

create-title = Create archive
create = Create
create-in = In {$folder}
browse = Browse...
choose-archive-folder = Where to put the archive
choose = Choose
test-after = Test after packing
trash-after = Delete after packing
archive = Archive
name = Name
format = Format
level = Compression
level-store = No compression
level-fast = Fast
level-normal = Normal
level-maximum = Maximum
password = Password
password-none = No password
hide-names = Encrypt file names too
name-empty = Give the archive a name
name-slash = A name cannot contain "/"
name-taken = "{$name}" already exists here
packing-title = Packing
packing = Packing "{$archive}"
pack-failed = The archive was not created
pack-test-failed = The archive was created, but its test found errors
pack-trash-failed = The archive was created, but the files were not moved to the trash

## The archive window

open-archive = Open archive
open = Open
loading = Reading the archive...
open-failed = The archive cannot be opened: {$reason}
names-encoding = File names in
column-name = Name
column-type = Type
column-size = Size
column-packed = Packed
column-modified = Modified
testing-title = Testing
testing = Testing "{$archive}"
test-ok = No errors found.
test-passed = Test finished
test-failed = The archive has errors

## Changing an archive

continue = Continue
add-files = Add files to the archive
updating-title = Updating
updating = Updating "{$archive}"
update-failed = The archive was not changed
delete-title = Delete from the archive?
delete-one = "{$name}" will be deleted from the archive. This cannot be undone.
delete-many = {$count} items will be deleted from the archive. This cannot be undone.

rename = Rename
rename-slash = A name cannot contain "/".
rename-dots = "." and ".." cannot be a name.
rename-exists = "{$name}" is already in this folder.
move-failed-title = Cannot move
move-into-itself = A folder cannot be moved into itself or into a folder inside it. Nothing was moved.
move-exists = "{$folder}" already holds: {$names}. Nothing was moved.

## Help menu and About

about = About
comment = Open, unpack, create and change archives
repository = Repository
report-problem = Report a problem
support = Support

## Dragging out of the archive window

drag-items = { $count ->
    [one] {$count} item
   *[other] {$count} items
}
drag-no-space-title = Not enough space
drag-no-space = To hand the selection to this program it has to be unpacked into "{$folder}" first: it needs {$needed} and {$reserve} to spare, {$free} is free. Nothing was unpacked.
drag-failed-title = The selection could not be handed over
busy-title = The archiver is busy
busy-body = Wait until the current operation finishes, then drag again.
