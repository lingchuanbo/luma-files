//! The taskbar's jump list: the tasks the LumaFiles button offers.
//!
//! Three entries only — show the window, search the computer, open the quick
//! launch — because a jump list is a shortcut menu, not a second settings page.
//!
//! The list is filed under the program's own id (its exe path), not an explicit
//! AppUserModelID: an unpackaged program that invents one and has no shortcut
//! carrying it has its list refused with access denied, which this was until the
//! first run showed it.
//!
//! Everything here is best effort: a policy that refuses destination lists, or a
//! test window without a real taskbar button, costs the list and nothing else.

/// Files the three tasks under the app's taskbar button.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn install() {
    if let Err(error) = write_tasks() {
        // Not fatal: the window is fine without a jump list.
        tracing::debug!("could not write the jump list: {error}");
    }
}

#[cfg(not(windows))]
pub fn install() {}

/// The tasks the list carries: what the row reads, and the command line that
/// performs it. Kept apart from the Shell code so the set is testable — the
/// command lines are the program's own subcommands (`search`, `quick_launcher`),
/// which `cli` reads.
pub(crate) fn tasks() -> [(&'static str, &'static str); 3] {
    [
        (nohrs_core::t!("Mostrar a janela"), ""),
        (nohrs_core::t!("Pesquisar no computador"), "search"),
        (nohrs_core::t!("Início rápido"), "quick_launcher"),
    ]
}

#[cfg(windows)]
fn staged<T>(stage: &str, result: windows::core::Result<T>) -> windows::core::Result<T> {
    result.map_err(|error| windows::core::Error::new(error.code(), format!("{stage}: {error}")))
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn write_tasks() -> windows::core::Result<()> {
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::Win32::UI::Shell::Common::{IObjectArray, IObjectCollection};
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{
        DestinationList, EnumerableObjectCollection, ICustomDestinationList, IShellLinkW, ShellLink,
    };
    use windows::core::{BSTR, GUID, HSTRING, Interface as _};

    // The title property (`System.Title`), which the taskbar shows as the task's
    // name; a link without one is shown as its target file name.
    const PKEY_TITLE: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0xf29f85e0_4ff9_1068_ab91_08002b27b3d9),
        pid: 2,
    };

    let Ok(exe) = std::env::current_exe() else {
        // Nothing to point a task at: no jump list, nothing else missing.
        return Ok(());
    };
    let exe = HSTRING::from(exe.to_string_lossy().as_ref());
    let tasks = tasks();

    // Shell objects want an apartment; the main thread already has one when
    // called from GPUI, and a second call on the same apartment is harmless.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let list: ICustomDestinationList = staged("create the destination list", unsafe {
        CoCreateInstance(&DestinationList, None, CLSCTX_INPROC_SERVER)
    })?;
    let mut slots = 0u32;
    let _removed: IObjectArray = staged("begin the list", unsafe { list.BeginList(&mut slots) })?;
    let collection: IObjectCollection = staged("create the task collection", unsafe {
        CoCreateInstance(&EnumerableObjectCollection, None, CLSCTX_INPROC_SERVER)
    })?;

    for (name, arguments) in tasks {
        let link: IShellLinkW = staged("create a shortcut", unsafe {
            CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
        })?;
        staged("point the shortcut at the program", unsafe {
            link.SetPath(&exe)
        })?;
        if !arguments.is_empty() {
            let arguments = HSTRING::from(arguments);
            staged("give the shortcut its arguments", unsafe {
                link.SetArguments(&arguments)
            })?;
        }
        // The name the taskbar shows comes from the link's title property, not
        // from the target: without it all three rows would read LumaFiles.exe.
        let store: IPropertyStore = link.cast()?;
        let title: PROPVARIANT = PROPVARIANT::from(BSTR::from(name));
        staged("name the shortcut", unsafe {
            store.SetValue(&PKEY_TITLE, &title)
        })?;
        staged("save the shortcut", unsafe { store.Commit() })?;
        let unknown: windows::core::IUnknown = link.cast()?;
        staged("add the task", unsafe { collection.AddObject(&unknown) })?;
    }

    let array: IObjectArray = staged("collect the tasks", collection.cast())?;
    staged("add the tasks", unsafe { list.AddUserTasks(&array) })?;
    staged("commit the list", unsafe { list.CommitList() })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_carries_the_three_tasks_with_the_programs_own_subcommands() {
        let tasks = tasks();
        assert_eq!(tasks.len(), 3);
        for (name, _) in tasks {
            assert!(!name.trim().is_empty(), "a task needs a name");
        }
        let arguments: Vec<&str> = tasks.iter().map(|(_, arguments)| *arguments).collect();
        assert_eq!(arguments, vec!["", "search", "quick_launcher"]);
    }
}
