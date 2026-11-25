app-title = Архіватор
window-title = { $archive } - Архіватор
no-archive = Архів не відкрито

## Команди на смузі під заголовком

add = Додати
extract = Розпакувати
test = Перевірити
delete = Видалити

## Вікно перебігу

progress-title = Розпакування
progress-percent = {$percent}% завершено
unpacking = Розпакування «{$archive}»
unpacking-of = {$what} ({$number} з {$count})
cancel = Скасувати
close = Закрити
choose-folder = Розпакувати до
unpack-here = Розпакувати сюди
unpack = Розпакувати
password-title = Потрібен пароль
password-body = Архів «{$archive}» захищено паролем.
password-wrong = Пароль неправильний
password-skipped = не розпаковано: немає пароля
conflict-title = «{$name}» вже існує
conflict-body = У теці «{$folder}» вже є файл із такою назвою.
conflict-for-all = Зробити так для всіх наступних файлів
replace = Замінити
skip = Пропустити
keep-both = Залишити обидва
finished-title = Розпакування завершено з проблемами
skipped-unsafe = {$count ->
    [one] {$count} запис пропущено: він опинився б поза текою
    [few] {$count} записи пропущено: вони опинилися б поза текою
   *[many] {$count} записів пропущено: вони опинилися б поза текою
}
error-unsupported = це не архів або його формат не підтримується
error-corrupt = архів пошкоджено ({$details})
error-no-space = на диску бракує місця

## Створення архіву

create-title = Створити архів
create = Створити
create-in = У {$folder}
archive = Архів
name = Назва
format = Формат
level = Стиснення
level-store = Без стиснення
level-fast = Швидке
level-normal = Звичайне
level-maximum = Максимальне
password = Пароль
password-none = Без пароля
hide-names = Шифрувати також назви файлів
name-empty = Дайте архіву назву
name-slash = Назва не може містити «/»
name-taken = «{$name}» тут уже існує
packing-title = Пакування
packing = Пакування «{$archive}»
pack-failed = Архів не створено

## Вікно архіву

open-archive = Відкрити архів
open = Відкрити
loading = Читання архіву…
open-failed = Архів не вдалося відкрити: {$reason}
names-encoding = Назви файлів у
column-name = Імʼя
column-size = Розмір
column-packed = Стиснуто
column-modified = Змінено
testing-title = Перевірка
testing = Перевірка «{$archive}»
test-ok = Помилок не знайдено.
test-passed = Перевірку завершено
test-failed = В архіві є помилки

## Зміна архіву

continue = Продовжити
add-files = Додати файли до архіву
updating-title = Оновлення
updating = Оновлення «{$archive}»
update-failed = Архів не змінено
delete-title = Видалити з архіву?
delete-one = «{$name}» буде видалено з архіву. Це не можна скасувати.
delete-many = {$count ->
    [one] {$count} елемент буде видалено з архіву. Це не можна скасувати.
    [few] {$count} елементи буде видалено з архіву. Це не можна скасувати.
   *[many] {$count} елементів буде видалено з архіву. Це не можна скасувати.
}

## Про програму

about = Про програму
comment = Перегляд, розпакування, створення і зміна архівів
repository = Репозиторій
support = Підтримка
