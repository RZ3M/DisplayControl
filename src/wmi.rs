//! Built-in (laptop) panel brightness through the WMI brightness provider
//! (`root\WMI: WmiMonitorBrightness / WmiMonitorBrightnessMethods`). This is the same
//! brightness the Windows slider and laptop Fn keys control.
//!
//! COM must already be initialized on the calling thread.

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoSetProxyBlanket, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Variant::{
    VARENUM, VARIANT, VT_I4, VT_UI1, VariantClear, VariantToStringAlloc, VariantToUInt32,
};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
    WBEM_GENERIC_FLAG_TYPE, WBEM_INFINITE, WbemLocator,
};
use windows::core::{BSTR, PCWSTR, w};

/// A VARIANT that is cleared (freeing any BSTR / interface it holds) when dropped.
struct Var(VARIANT);

impl Var {
    fn empty() -> Var {
        Var(VARIANT::default())
    }

    fn i4(v: i32) -> Var {
        let mut var = Var::empty();
        unsafe {
            let inner = &mut *var.0.Anonymous.Anonymous;
            inner.vt = VT_I4;
            inner.Anonymous.lVal = v;
        }
        var
    }

    fn u1(v: u8) -> Var {
        let mut var = Var::empty();
        unsafe {
            let inner = &mut *var.0.Anonymous.Anonymous;
            inner.vt = VT_UI1;
            inner.Anonymous.bVal = v;
        }
        var
    }

    fn string(&self) -> Option<String> {
        unsafe {
            let p = VariantToStringAlloc(&self.0).ok()?;
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const _));
            s
        }
    }
}

impl Drop for Var {
    fn drop(&mut self) {
        unsafe {
            if (*self.0.Anonymous.Anonymous).vt != VARENUM(0) {
                let _ = VariantClear(&mut self.0);
            }
        }
    }
}

pub struct Wmi {
    svc: IWbemServices,
}

impl Wmi {
    pub fn connect() -> Option<Wmi> {
        unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).ok()?;
            let svc = locator
                .ConnectServer(
                    &BSTR::from("ROOT\\WMI"),
                    &BSTR::new(),
                    &BSTR::new(),
                    &BSTR::new(),
                    0,
                    &BSTR::new(),
                    None,
                )
                .ok()?;
            CoSetProxyBlanket(
                &svc,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                PCWSTR::null(),
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )
            .ok()?;
            Some(Wmi { svc })
        }
    }

    fn first(&self, query: &str) -> Option<IWbemClassObject> {
        unsafe {
            let flags = WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0);
            let rows = self.svc.ExecQuery(&BSTR::from("WQL"), &BSTR::from(query), flags, None).ok()?;
            let mut objs = [None];
            let mut n = 0u32;
            rows.Next(WBEM_INFINITE, &mut objs, &mut n).ok().ok()?;
            if n == 0 { None } else { objs[0].take() }
        }
    }

    /// Current brightness in percent.
    pub fn get(&self) -> Option<u32> {
        let obj = self.first("SELECT CurrentBrightness FROM WmiMonitorBrightness WHERE Active=TRUE")?;
        unsafe {
            let mut v = Var::empty();
            obj.Get(w!("CurrentBrightness"), 0, &mut v.0, None, None).ok()?;
            VariantToUInt32(&v.0).ok().map(|b| b.min(100))
        }
    }

    /// Sets brightness in percent.
    pub fn set(&self, percent: u32) -> bool {
        self.try_set(percent).is_some()
    }

    fn try_set(&self, percent: u32) -> Option<()> {
        let inst = self.first("SELECT * FROM WmiMonitorBrightnessMethods WHERE Active=TRUE")?;
        unsafe {
            let mut path = Var::empty();
            inst.Get(w!("__PATH"), 0, &mut path.0, None, None).ok()?;
            let path = BSTR::from(path.string()?);

            let mut class: Option<IWbemClassObject> = None;
            self.svc
                .GetObject(&BSTR::from("WmiMonitorBrightnessMethods"), Default::default(), None, Some(&mut class as *mut _), None)
                .ok()?;
            let class = class?;
            let mut in_sig: Option<IWbemClassObject> = None;
            class.GetMethod(w!("WmiSetBrightness"), 0, &mut in_sig, std::ptr::null_mut()).ok()?;
            let args = in_sig?.SpawnInstance(0).ok()?;
            args.Put(w!("Timeout"), 0, &Var::i4(0).0, 0).ok()?;
            args.Put(w!("Brightness"), 0, &Var::u1(percent.min(100) as u8).0, 0).ok()?;
            self.svc
                .ExecMethod(&path, &BSTR::from("WmiSetBrightness"), Default::default(), None, &args, None, None)
                .ok()?;
            Some(())
        }
    }
}
