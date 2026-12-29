//! Flat commands in Show more options and on Windows 10.
//! <https://learn.microsoft.com/windows/win32/shell/shortcut-menu-using-dynamic-verbs>

use std::cell::{OnceCell, RefCell};

use windows::{
    Win32::{
        Foundation::{E_INVALIDARG, E_NOTIMPL, E_POINTER, S_OK},
        Graphics::Gdi::HBITMAP,
        System::{Com::IDataObject, Registry::HKEY},
        UI::{
            Shell::{
                CMF_DEFAULTONLY, CMF_NOVERBS, CMINVOKECOMMANDINFO, Common::ITEMIDLIST,
                IContextMenu, IContextMenu_Impl, IShellExtInit, IShellExtInit_Impl,
                IShellItemArray, SHCreateShellItemArrayFromDataObject,
            },
            WindowsAndMessaging::{
                CreateIconFromResourceEx, GetIconInfo, GetSystemMetrics, HMENU, ICONINFO,
                InsertMenuW, LR_DEFAULTCOLOR, MENUITEMINFOW, MF_BYPOSITION, MF_SEPARATOR,
                MF_STRING, MIIM_BITMAP, SM_CXSMICON, SetMenuItemInfoW,
            },
        },
    },
    core::{GUID, HRESULT, HSTRING, IUnknown, Owned, PSTR, Ref, Result, implement},
};

use crate::{
    command::{Lifetime, invoke, menu_for},
    menu::Verb,
};

pub const CLASS: GUID = GUID::from_u128(0xe132b35e_166c_4e42_bdac_e5abc35c428e);

pub fn handler() -> IUnknown {
    Classic {
        selection: RefCell::default(),
        icon: OnceCell::new(),
        _lifetime: Lifetime::new(),
    }
    .into()
}

/// The bitmap is borrowed by every row for the life of the menu. Use the
/// embedded app icon so building a menu never has to open an executable.
fn icon() -> Option<Owned<HBITMAP>> {
    // CreateIconFromResourceEx requires DWORD alignment.
    #[repr(align(4))]
    struct Aligned<const N: usize>([u8; N]);
    const PNG: &[u8] = &Aligned(*include_bytes!(
        "../../../apps/desktop/src-tauri/icons/32x32.png"
    ))
    .0;
    // SAFETY: this fixed PNG is part of the program. The icon and the two
    // independent bitmaps returned by GetIconInfo all belong to us.
    unsafe {
        let size = GetSystemMetrics(SM_CXSMICON);
        let icon = Owned::new(
            CreateIconFromResourceEx(PNG, true, 0x30000, size, size, LR_DEFAULTCOLOR).ok()?,
        );
        let mut info = ICONINFO::default();
        GetIconInfo(*icon, &mut info).ok()?;
        drop(Owned::new(info.hbmMask));
        Some(Owned::new(info.hbmColor))
    }
}

#[implement(IShellExtInit, IContextMenu)]
struct Classic {
    selection: RefCell<Option<(IShellItemArray, Vec<Verb>)>>,
    icon: OnceCell<Option<Owned<HBITMAP>>>,
    _lifetime: Lifetime,
}

impl IShellExtInit_Impl for Classic_Impl {
    fn Initialize(&self, _: *const ITEMIDLIST, data: Ref<IDataObject>, _: HKEY) -> Result<()> {
        self.selection.take();
        // SAFETY: Explorer supplies the selection for this call. The shell
        // returns an owned array which stays on this object's apartment.
        let items = unsafe { SHCreateShellItemArrayFromDataObject(data.ok()?) }?;
        self.selection.replace(Some((items, Vec::new())));
        Ok(())
    }
}

impl IContextMenu_Impl for Classic_Impl {
    fn QueryContextMenu(
        &self,
        menu: HMENU,
        index: u32,
        first: u32,
        last: u32,
        flags: u32,
    ) -> HRESULT {
        if flags & (CMF_DEFAULTONLY | CMF_NOVERBS) != 0 {
            return S_OK;
        }
        let Some((items, _)) = self.selection.take() else {
            return S_OK;
        };
        let mut verbs = menu_for(&items).unwrap_or_default().verbs;
        let mut position = index;
        let mut used = 0;
        for verb in &verbs {
            let Some(id) = first.checked_add(used).filter(|id| *id <= last) else {
                break;
            };
            if used == u16::MAX as u32 {
                break;
            }
            // SAFETY: the shell lends the menu and an inclusive range of IDs.
            // InsertMenuW copies each label before returning.
            unsafe {
                if used > 0
                    && verb.separator
                    && InsertMenuW(menu, position, MF_BYPOSITION | MF_SEPARATOR, 0, None).is_ok()
                {
                    position = position.saturating_add(1);
                }
                if InsertMenuW(
                    menu,
                    position,
                    MF_BYPOSITION | MF_STRING,
                    id as usize,
                    &HSTRING::from(&verb.title),
                )
                .is_err()
                {
                    break;
                }
                if let Some(bitmap) = self.icon.get_or_init(icon) {
                    let info = MENUITEMINFOW {
                        cbSize: size_of::<MENUITEMINFOW>() as u32,
                        fMask: MIIM_BITMAP,
                        hbmpItem: **bitmap,
                        ..Default::default()
                    };
                    let _ = SetMenuItemInfoW(menu, position, true, &info);
                }
            }
            used += 1;
            position = position.saturating_add(1);
        }
        // InvokeCommand receives an offset in this exact menu. The user may
        // have changed the enabled commands since opening it.
        verbs.truncate(used as usize);
        self.selection.replace(Some((items, verbs)));
        HRESULT(used as i32)
    }

    fn InvokeCommand(&self, info: *const CMINVOKECOMMANDINFO) -> Result<()> {
        // SAFETY: the shell provides a command structure. Only numeric
        // offsets are supported, never dereference a string verb.
        let offset = unsafe { info.as_ref() }.ok_or(E_POINTER)?.lpVerb.0 as usize;
        let (items, verb) = {
            let selection = self.selection.borrow();
            let (items, verbs) = selection.as_ref().ok_or(E_INVALIDARG)?;
            (
                items.clone(),
                verbs.get(offset).ok_or(E_INVALIDARG)?.clone(),
            )
        };
        invoke(&verb, &items)
    }

    fn GetCommandString(&self, _: usize, _: u32, _: *const u32, _: PSTR, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}
