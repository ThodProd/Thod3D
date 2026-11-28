use anyhow::{ensure, Result};
use std::{ffi::OsString, io, os::windows::ffi::OsStrExt, path::Path};
use windows_sys::Win32::UI::{
    Shell::{SHChangeNotify, ShellExecuteW, SHCNE_ASSOCCHANGED, SHCNF_IDLIST},
    WindowsAndMessaging::SW_SHOWNORMAL,
};
use winreg::{enums::*, RegKey, RegValue};

const APP: &str = "Thod3D";
const PROG_ID: &str = "ThodProd.Thod3D.Model";
const OWNER: &str = "ThodProd.Thod3D";
const OWNER_VALUE: &str = "Thod3D.Owner";
const CLASSES: &str = r"Software\Classes";
const CAPABILITIES: &str = r"Software\ThodProd\Thod3D\Capabilities";
const REGISTERED: &str = r"Software\RegisteredApplications";
const APPLICATION: &str = r"Applications\thod3d.exe";
const APP_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\App Paths\thod3d.exe";
const THUMBNAIL_HANDLER: &str = "{E357FCCD-A995-4576-B01F-234630154E96}";
const THUMBNAIL_CLASS: &str = "{42D180AB-8714-4DE7-97EF-B325348AE7D2}";
const THUMBNAIL_DLL: &str = "Thod3DThumbnail.dll";
fn extensions() -> impl Iterator<Item = String> {
    crate::import::OPEN_FORMATS
        .iter()
        .map(|ext| format!(".{ext}"))
}

pub fn run(flag: &Path) -> Option<Result<()>> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    Some(match flag.to_str()? {
        "--register-integrations" => register(&user),
        "--unregister-integrations" => unregister(&user),
        "--default-editor" => register(&user).and_then(|()| open_settings()),
        _ => return None,
    })
}

fn owned(key: &RegKey) -> bool {
    key.get_value::<String, _>(OWNER_VALUE)
        .is_ok_and(|name| name == OWNER)
}

fn create_owned(parent: &RegKey, path: &str) -> Result<RegKey> {
    let (key, disposition) = parent.create_subkey(path)?;
    ensure!(
        disposition == REG_CREATED_NEW_KEY || owned(&key),
        "Запись реестра уже занята: {path}"
    );
    key.set_value(OWNER_VALUE, &OWNER)?;
    Ok(key)
}

fn set_open(key: &RegKey, icon: &OsString, command: &OsString) -> io::Result<()> {
    key.create_subkey("DefaultIcon")?.0.set_value("", icon)?;
    key.create_subkey(r"shell\open\command")?
        .0
        .set_value("", command)
}

fn register(user: &RegKey) -> Result<()> {
    let exe = std::env::current_exe()?;
    let mut quoted = OsString::from("\"");
    quoted.push(exe.as_os_str());
    quoted.push("\"");
    let mut icon = quoted.clone();
    icon.push(",0");
    let mut command = quoted;
    command.push(" --target \"%1\"");
    let classes = user.create_subkey(CLASSES)?.0;
    let app_path = create_owned(user, APP_PATH)?;
    let prog = create_owned(&classes, PROG_ID)?;
    let application = create_owned(&classes, APPLICATION)?;
    let capabilities = create_owned(user, CAPABILITIES)?;
    let registered = user.create_subkey(REGISTERED)?.0;
    if let Some(previous) = optional(registered.get_value::<String, _>(APP))? {
        ensure!(
            previous == CAPABILITIES,
            "Имя Thod3D уже зарегистрировано другим приложением"
        );
    }
    app_path.set_value("", &exe.as_os_str())?;
    prog.set_value("", &"3D-модель Thod3D")?;
    let identity = prog.create_subkey("Application")?.0;
    identity.set_value("ApplicationName", &APP)?;
    identity.set_value("ApplicationIcon", &icon)?;
    application.set_value("FriendlyAppName", &APP)?;
    set_open(&prog, &icon, &command)?;
    set_open(&application, &icon, &command)?;
    capabilities.set_value("ApplicationName", &APP)?;
    capabilities.set_value("ApplicationDescription", &"Редактор 3D-моделей для печати")?;
    capabilities.set_value("ApplicationIcon", &icon)?;
    let supported = application.create_subkey("SupportedTypes")?.0;
    let associations = capabilities.create_subkey("FileAssociations")?.0;
    for extension in extensions() {
        supported.set_value(&extension, &"")?;
        associations.set_value(&extension, &PROG_ID)?;
        classes
            .create_subkey(format!(r"{extension}\OpenWithProgids"))?
            .0
            .set_raw_value(
                PROG_ID,
                &RegValue {
                    bytes: Vec::new(),
                    vtype: REG_NONE,
                },
            )?;
    }
    registered.set_value(APP, &CAPABILITIES)?;
    register_thumbnails(&classes, user, &exe)?;
    notify();
    Ok(())
}

fn thumbnail_key(class: &str) -> String {
    format!(r"{class}\ShellEx\{THUMBNAIL_HANDLER}")
}

fn external_thumbnail(class: &str) -> bool {
    RegKey::predef(HKEY_CLASSES_ROOT).open_subkey(thumbnail_key(class)).ok()
        .and_then(|key| key.get_value::<String, _>("").ok())
        .is_some_and(|value| !value.trim().is_empty() && !value.eq_ignore_ascii_case(THUMBNAIL_CLASS))
}

fn register_thumbnails(classes: &RegKey, user: &RegKey, exe: &Path) -> Result<()> {
    let dll = exe.with_file_name(THUMBNAIL_DLL);
    ensure!(dll.is_file(), "В пакете отсутствует {THUMBNAIL_DLL}");
    let class = create_owned(classes, &format!(r"CLSID\{THUMBNAIL_CLASS}"))?;
    class.set_value("", &"Thod3D Model Thumbnail")?;
    let server = class.create_subkey("InprocServer32")?.0;
    server.set_value("", &dll.as_os_str())?;
    server.set_value("ThreadingModel", &"Apartment")?;
    let merged = RegKey::predef(HKEY_CLASSES_ROOT);
    for extension in crate::import::NATIVE_FORMATS.iter().chain(["thod3d", "blend"].iter()) {
        let extension = format!(".{extension}");
        let association = merged.open_subkey(&extension).ok();
        let user_choice = user.open_subkey(format!(
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{extension}\UserChoice"
        )).ok().and_then(|key| key.get_value::<String, _>("ProgId").ok());
        let default = association.as_ref().and_then(|key| key.get_value::<String, _>("").ok());
        let system = format!(r"SystemFileAssociations\{extension}");
        let path = thumbnail_key(&extension);
        if external_thumbnail(&extension) || external_thumbnail(&system)
            || user_choice.as_deref().is_some_and(external_thumbnail)
            || default.as_deref().is_some_and(external_thumbnail)
        {
            delete_thumbnail(classes, &path)?;
            continue;
        }
        if let Some(key) = optional(classes.open_subkey(&path))? {
            if !owned(&key) {
                continue;
            }
        }
        create_owned(classes, &path)?.set_value("", &THUMBNAIL_CLASS)?;
    }
    Ok(())
}

fn delete_thumbnail(classes: &RegKey, path: &str) -> Result<()> {
    if optional(classes.open_subkey(path))?.is_some_and(|key| {
        owned(&key) && key.get_value::<String, _>("").is_ok_and(|value| value.eq_ignore_ascii_case(THUMBNAIL_CLASS))
    }) {
        optional(classes.delete_subkey_all(path))?;
    }
    Ok(())
}

fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn delete_owned(parent: &RegKey, path: &str) -> Result<()> {
    if optional(parent.open_subkey(path))?.is_some_and(|key| owned(&key)) {
        optional(parent.delete_subkey_all(path))?;
    }
    Ok(())
}

fn unregister(user: &RegKey) -> Result<()> {
    let exe = std::env::current_exe()?;
    if !optional(user.open_subkey(APP_PATH))?.is_some_and(|key| {
        owned(&key)
            && key
                .get_value::<OsString, _>("")
                .is_ok_and(|path| path == exe.as_os_str())
    }) {
        return Ok(());
    }
    if let Some(classes) = optional(user.open_subkey_with_flags(CLASSES, KEY_READ | KEY_WRITE))? {
        for extension in extensions() {
            delete_thumbnail(&classes, &thumbnail_key(&extension))?;
            if let Some(key) = optional(
                classes
                    .open_subkey_with_flags(format!(r"{extension}\OpenWithProgids"), KEY_SET_VALUE),
            )? {
                optional(key.delete_value(PROG_ID))?;
            }
        }
        delete_owned(&classes, PROG_ID)?;
        delete_owned(&classes, APPLICATION)?;
        delete_owned(&classes, &format!(r"CLSID\{THUMBNAIL_CLASS}"))?;
    }
    if let Some(registered) =
        optional(user.open_subkey_with_flags(REGISTERED, KEY_READ | KEY_WRITE))?
    {
        if optional(registered.get_value::<String, _>(APP))?.as_deref() == Some(CAPABILITIES) {
            optional(registered.delete_value(APP))?;
        }
    }
    delete_owned(user, CAPABILITIES)?;
    delete_owned(user, APP_PATH)?;
    notify();
    Ok(())
}

fn notify() {
    unsafe {
        SHChangeNotify(
            SHCNE_ASSOCCHANGED as i32,
            SHCNF_IDLIST,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
}

fn open_settings() -> Result<()> {
    for uri in [
        "ms-settings:defaultapps?registeredAppUser=Thod3D",
        "ms-settings:defaultapps",
    ] {
        let wide: Vec<_> = std::ffi::OsStr::new(uri).encode_wide().chain([0]).collect();
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                std::ptr::null(),
                wide.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        if result > 32 {
            return Ok(());
        }
    }
    anyhow::bail!("Не удалось открыть настройки приложений по умолчанию")
}
