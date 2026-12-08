//! The app's shortcuts in its jump list: the taskbar button's and the Start
//! menu entry's menu. Each is a task, a link to the program started with
//! `--viso-shortcut=<id>`, which hands the pick to the running instance as
//! any start hands over what it opens. An app with document types keeps
//! the jump list's "Recent" category, which a custom list replaces.

use std::mem::ManuallyDrop;

use ::windows::Win32::Foundation::PROPERTYKEY;
use ::windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use ::windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemAlloc};
use ::windows::Win32::System::Variant::VT_LPWSTR;
use ::windows::Win32::UI::Shell::Common::{IObjectArray, IObjectCollection};
use ::windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use ::windows::Win32::UI::Shell::{
    DestinationList, EnumerableObjectCollection, ICustomDestinationList, IShellLinkW, KDC_RECENT,
    ShellLink,
};
use ::windows::core::{GUID, HSTRING, Interface, PWSTR, Result};

use super::super::links::{SHORTCUT_ARG, declared_extensions};
use crate::shell::AppShortcut;

/// `System.Title`, the name a jump list shows for a link.
const TITLE: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xf29f85e0_4ff9_1068_ab91_08002b27b3d9),
    pid: 2,
};

/// Makes `shortcuts` the jump list's tasks, in order, in place of those
/// there; an empty list and no document types leave the system's own list.
/// On the thread COM is initialized on.
pub(super) fn set(shortcuts: &[AppShortcut]) -> Result<()> {
    let recent = declared_extensions().next().is_some();
    // SAFETY: COM calls on interfaces this function made, on a thread the
    // backend initialized COM on.
    unsafe {
        let list: ICustomDestinationList =
            CoCreateInstance(&DestinationList, None, CLSCTX_INPROC_SERVER)?;
        if shortcuts.is_empty() && !recent {
            return list.DeleteList(None);
        }
        let mut slots = 0u32;
        let _removed: IObjectArray = list.BeginList(&mut slots)?;
        if recent {
            list.AppendKnownCategory(KDC_RECENT)?;
        }
        if !shortcuts.is_empty() {
            let exe = HSTRING::from(std::env::current_exe().unwrap_or_default().as_os_str());
            let tasks: IObjectCollection =
                CoCreateInstance(&EnumerableObjectCollection, None, CLSCTX_INPROC_SERVER)?;
            for shortcut in shortcuts {
                tasks.AddObject(&task(&exe, shortcut)?)?;
            }
            list.AddUserTasks(&tasks.cast::<IObjectArray>()?)?;
        }
        list.CommitList()
    }
}

/// The task for `shortcut`: a link to `exe` with its argument, titled and
/// described, with the program's icon.
fn task(exe: &HSTRING, shortcut: &AppShortcut) -> Result<IShellLinkW> {
    // SAFETY: COM calls on the link this function made; the strings outlive
    // each call, which copies them.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(exe)?;
        link.SetArguments(&HSTRING::from(format!("{SHORTCUT_ARG}{}", shortcut.id)))?;
        link.SetIconLocation(exe, 0)?;
        if let Some(subtitle) = &shortcut.subtitle {
            link.SetDescription(&HSTRING::from(subtitle.as_str()))?;
        }
        let store: IPropertyStore = link.cast()?;
        let title = text(&shortcut.title)?;
        store.SetValue(&TITLE, &title)?;
        store.Commit()?;
        Ok(link)
    }
}

/// `text` as a property value of type `VT_LPWSTR`, its string allocated
/// with COM's allocator, which dropping the value frees.
fn text(text: &str) -> Result<PROPVARIANT> {
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    // SAFETY: an allocation of the string's size, filled whole below.
    let string = unsafe { CoTaskMemAlloc(wide.len() * 2) }.cast::<u16>();
    if string.is_null() {
        return Err(::windows::Win32::Foundation::E_OUTOFMEMORY.into());
    }
    // SAFETY: `string` holds `wide.len()` units, none overlapping `wide`.
    unsafe { std::ptr::copy_nonoverlapping(wide.as_ptr(), string, wide.len()) };
    Ok(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_LPWSTR,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    pwszVal: PWSTR(string),
                },
            }),
        },
    })
}
