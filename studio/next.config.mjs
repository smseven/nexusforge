/** @type {import('next').NextConfig} */
const nextConfig = {
  // 정적 빌드(out/)를 Rust 서버와 데스크톱 앱이 그대로 서빙한다.
  output: 'export',
  devIndicators: false,
};
export default nextConfig;
