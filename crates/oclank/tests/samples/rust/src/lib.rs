//! A sample a sandboxed command builds and tests, with a dependency from
//! outside the workspace.

/// The greeting for `name`.
#[must_use]
pub fn greet(name: &str) -> String {
    greeting::hello(name)
}

#[cfg(test)]
mod tests {
    #[test]
    fn greets_through_its_dependency() {
        assert_eq!(super::greet("you"), "hello, you");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn serves_on_localhost() {
        use std::io::{Read as _, Write as _};
        use std::net::{TcpListener, TcpStream};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut served, _) = listener.accept().unwrap();
        client.write_all(b"ping").unwrap();
        let mut read = [0; 4];
        served.read_exact(&mut read).unwrap();
        assert_eq!(&read, b"ping");
    }
}
