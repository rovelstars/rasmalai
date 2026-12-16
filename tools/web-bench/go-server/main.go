package main

import (
	"net/http"
	"os"
	"strconv"
)

var plaintextBody = []byte("Hello, World!")
var jsonBody = []byte(`{"message":"Hello, World!"}`)

func serve(w http.ResponseWriter, contentType string, body []byte) {
	h := w.Header()
	h.Set("Content-Type", contentType)
	h.Set("Content-Length", strconv.Itoa(len(body)))
	w.WriteHeader(http.StatusOK)
	_, _ = w.Write(body)
}

func main() {
	port := os.Getenv("PORT")
	if port == "" {
		port = "8080"
	}
	mux := http.NewServeMux()
	mux.HandleFunc("/plaintext", func(w http.ResponseWriter, r *http.Request) {
		serve(w, "text/plain", plaintextBody)
	})
	mux.HandleFunc("/json", func(w http.ResponseWriter, r *http.Request) {
		serve(w, "application/json", jsonBody)
	})
	srv := &http.Server{
		Addr:        "127.0.0.1:" + port,
		Handler:     mux,
		IdleTimeout: 120000000000,
	}
	_ = srv.ListenAndServe()
}
