app-title = Архіватор
window-title = { $archive } - Архіватор
no-archive = Архів не відкрито

## Меню

menu-file = Файл
menu-commands = Команди
menu-view = Вигляд
menu-help = Довідка
menu-open-archive = Відкрити архів...
menu-info = Інформація
menu-add = Додати файли...
menu-extract = Розпакувати до...
add = Додати
test = Перевірити
delete = Видалити
reload = Оновити

## Рядок адреси і рядок стану

go-up = На рівень вище
status-items =
    { $items } { $items ->
        [one] елемент
        [few] елементи
        [many] елементів
       *[other] елемента
    }
status-selected = { $selected } вибрано

## Інформація про архів

info-title = Інформація про архів
info-file = Файл
info-archive-size = Розмір архіву
info-files = Файлів
info-folders = Тек
info-unpacked = Розпакований розмір
info-ratio = Стиснення
info-ratio-value = {$percent}% від початкового розміру
info-encryption = Шифрування
info-encryption-none = Немає
info-encryption-data = Вміст файлів
info-encryption-names = Вміст і назви файлів
info-names = Кодування назв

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
browse = Огляд...
choose-archive-folder = Куди покласти архів
choose = Вибрати
test-after = Перевірити після пакування
trash-after = Видалити після пакування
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
pack-test-failed = Архів створено, але перевірка знайшла помилки
pack-trash-failed = Архів створено, але файли не перенесено до кошика

## Вікно архіву

open-archive = Відкрити архів
open = Відкрити
loading = Читання архіву…
open-failed = Архів не вдалося відкрити: {$reason}
names-encoding = Назви файлів у
column-name = Назва
column-type = Тип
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

rename = Перейменувати
rename-slash = Назва не може містити «/».
rename-dots = «.» і «..» не можуть бути назвою.
rename-exists = «{$name}» вже є в цій теці.
move-failed-title = Перенесення неможливе
move-into-itself = Теку не можна перенести в неї саму чи в теку всередині неї. Нічого не перенесено.
move-exists = У «{$folder}» вже є: {$names}. Нічого не перенесено.

## Меню «Довідка» і «Про програму»

about = Про програму
comment = Перегляд, розпакування, створення і зміна архівів
repository = Репозиторій
report-problem = Повідомити про помилку
support = Підтримка

## Перетягування з вікна архіву

drag-items = { $count ->
    [one] {$count} елемент
    [few] {$count} елементи
   *[many] {$count} елементів
}
drag-no-space-title = Недостатньо місця
drag-no-space = Щоб передати вибране цій програмі, його треба спершу розпакувати в «{$folder}»: потрібно {$needed} і ще {$reserve} запасу, вільно {$free}. Нічого не розпаковано.
drag-failed-title = Не вдалося передати вибране
busy-title = Архіватор зайнятий
busy-body = Зачекайте, поки завершиться поточна операція, і перетягніть ще раз.
