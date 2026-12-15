pub trait Carrier<Input: ?Sized> {
    type Output: ?Sized;
}

pub trait Witness<Input: ?Sized> {}
pub trait SizedBlanket {}
pub trait OpenBlanket {}
impl<T> SizedBlanket for T {}
impl<T: ?Sized> OpenBlanket for T {}

pub struct SizedInput<T>(T);
pub struct OpenInput<T: ?Sized>(T);

const _: () = {
    pub struct Hidden<T>(T);
    impl<T> Carrier<T> for SizedInput<T> {
        type Output = Hidden<T>;
    }
    impl<T> Witness<SizedInput<T>> for Hidden<T> {}
};

const _: () = {
    pub struct Hidden<T: ?Sized>(T);
    impl<T: ?Sized> Carrier<T> for OpenInput<T> {
        type Output = Hidden<T>;
    }
    impl<T: ?Sized> Witness<OpenInput<T>> for Hidden<T> {}
};

// rustc selects the independent scoped implementations for both associated types.
fn rustc_selection() {
    fn needs_sized<T: Witness<SizedInput<u32>> + SizedBlanket>() {}
    fn needs_open<T: Witness<OpenInput<str>> + OpenBlanket + ?Sized>() {}

    needs_sized::<<SizedInput<u32> as Carrier<u32>>::Output>();
    needs_open::<<OpenInput<str> as Carrier<str>>::Output>();
}
